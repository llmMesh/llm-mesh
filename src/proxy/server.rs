//! The HTTP server: its thread, its listener, its connections, who may call, and the routes
//! it answers itself.

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener as StdListener};
use std::sync::atomic::AtomicU64;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{Service, service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use mesh_net::wire;
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinSet;
use tokio::time::sleep;

use super::bodies::Bodies;
use super::choose::{Offer, served};
use super::contract::{
    Endpoint, LanOpenFailure, MayLeave, MembersCell, NewsSink, Opened, OwnStatus, PeersLink,
    PortProblem, ServingCell, Sink,
};
use super::errors;
use super::gate::Gate;
use super::generate::{came_back, generate};
use super::lan::LanCell;
use super::members;
use super::origin::{OriginCheck, check_any_origin, check_origin, from_lan, host_allowed};
use super::queue::Queues;
use super::remembered::Remembered;
use super::socket::{Io, Socket};
use super::statuses::{self, Link, LinkCell};
use crate::run_out::run_out;

/// How long to wait after a connection could not be accepted, so that a lasting cause (no
/// more sockets) does not keep the thread busy.
const ACCEPT_RETRY: Duration = Duration::from_millis(50);

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// The longest request body, in bytes.
    pub body: usize,
    /// The longest body of a member's request.
    pub member_body: usize,
    /// What all bodies held at once may add up to, members' included, in bytes.
    pub bodies: usize,
    /// How much of that members' bodies may take, so that they always leave some for this machine.
    pub members_bodies: usize,
    /// How many of this machine's own generation requests may wait for their turn at each engine.
    pub waiting: usize,
    /// How many of all members' may, and how many of one member's.
    pub members_waiting: usize,
    pub one_member_waiting: usize,
    /// How many connections may be open at once; one more is closed at once.
    pub connections: usize,
    /// How many of them may be the LAN's; one more is closed at once.
    pub lan_connections: usize,
    /// How many streams of all members may be open at once, and how many of one member; one more is
    /// dropped at once.
    pub members_streams: usize,
    pub one_member_streams: usize,
    /// How long a client may take to send its headers.
    pub headers: Duration,
    /// How long a client may be silent while it sends its body.
    pub body_silence: Duration,
    /// How long a member's body may take from the head of its request to the end, at any pace.
    pub member_body_time: Duration,
    /// How long a client may take nothing of an answer that is ready for it.
    pub write_stall: Duration,
    /// How long a member may do that in all while it is given one answer, so that taking a little
    /// now and then does not keep the engine from others.
    pub member_stall: Duration,
    /// How long what a client still sends is discarded once it has its last answer.
    pub drain: Duration,
    /// How long, after `drain`, a member's stream is kept for a pass when the member has not
    /// closed its end yet: as long as `ACCEPTER_LINGERS` in `mesh-net` holds its connection.
    pub linger_after_drain: Duration,
    /// How long an engine may take to say what it has loaded, just before a member's request goes to
    /// it, connecting included.
    pub second_look: Duration,
    /// How long an engine may take for the text of an error, once a member's request has failed.
    /// The engine is not free before.
    pub error_text: Duration,
    /// The longest answer to a member that is not streamed: it is read whole before it goes on.
    pub member_answer: usize,
}

impl Limits {
    pub const APP: Limits = Limits {
        body: 64 * 1024 * 1024,
        member_body: wire::MAX_BODY,
        bodies: 256 * 1024 * 1024,
        members_bodies: 128 * 1024 * 1024,
        waiting: 32,
        members_waiting: 16,
        one_member_waiting: 4,
        connections: 64,
        lan_connections: 48,
        members_streams: 64,
        one_member_streams: 8,
        headers: Duration::from_secs(10),
        body_silence: Duration::from_secs(30),
        member_body_time: Duration::from_secs(120),
        write_stall: Duration::from_secs(30),
        member_stall: Duration::from_secs(60),
        drain: Duration::from_secs(1),
        linger_after_drain: Duration::from_secs(30),
        second_look: Duration::from_secs(5),
        error_text: Duration::from_secs(3),
        member_answer: 64 * 1024 * 1024,
    };
}

/// The running proxy. Cloning gives another handle on the same one; dropping the last one
/// stops it.
#[derive(Clone)]
pub struct Proxy(Arc<Running>);

struct Running {
    orders: UnboundedSender<Order>,
    /// `None` once the thread has been waited for.
    thread: Mutex<Option<JoinHandle<()>>>,
    /// The last listening failure that was said for each address, until it changes or a listener of
    /// that address works again.
    listen_trouble: ListenTrouble,
    /// The address of each listener opened so far, as the system gives it.
    #[cfg(test)]
    opened: Mutex<Vec<std::net::SocketAddr>>,
}

/// Which of the two addresses a listener uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ListenPlace {
    Loopback,
    Any,
}

/// Says a listening failure once for each address, until another reason comes or a listener of
/// that address works again.
#[derive(Default)]
struct ListenTrouble {
    loopback: Mutex<Option<String>>,
    any: Mutex<Option<String>>,
    #[cfg(test)]
    said: Mutex<Vec<String>>,
}

impl ListenTrouble {
    fn last(&self, place: ListenPlace) -> &Mutex<Option<String>> {
        match place {
            ListenPlace::Loopback => &self.loopback,
            ListenPlace::Any => &self.any,
        }
    }

    /// Whether `line` is new for `place` and is to be said. Remembers it either way.
    fn accepts(&self, place: ListenPlace, line: &str) -> bool {
        let mut last = self.last(place).lock().unwrap_or_else(PoisonError::into_inner);
        if last.as_deref() == Some(line) {
            return false;
        }
        *last = Some(line.to_owned());
        #[cfg(test)]
        self.said.lock().unwrap_or_else(PoisonError::into_inner).push(line.to_owned());
        true
    }

    /// A listener of `place` works again: only its own last failure is forgotten.
    fn works(&self, place: ListenPlace) {
        *self.last(place).lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    #[cfg(test)]
    fn said(&self) -> Vec<String> {
        self.said.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

enum Order {
    /// Serve on this listener from now on, in place of all listeners before.
    Serve(StdListener),
    /// Serve on the wide listener as well, beside the narrow one.
    #[allow(dead_code)] // used by the core's LAN commands
    AddWide(StdListener, std_mpsc::Sender<Result<(), PortProblem>>),
    /// Drop the wide listener, if there is one, and reply on which port it was and whether
    /// 127.0.0.1 still listens.
    #[allow(dead_code)] // used by the core's LAN commands
    DropWide(std_mpsc::Sender<(Option<u16>, bool)>),
    /// Reply on the port of the wide listener, if there is one.
    #[allow(dead_code)] // used by the core's LAN commands
    WidePort(std_mpsc::Sender<Option<u16>>),
    /// Drop every listener, and reply on the port that was listening, if there was one.
    #[cfg(not(windows))]
    #[allow(dead_code)] // used by the core's LAN commands
    DropAll(std_mpsc::Sender<Option<u16>>),
    /// Answer on this stream too.
    #[cfg(test)]
    Talk(Box<dyn Io>, Option<SocketAddr>),
    /// Ask and answer the members this way from now on, and have done with the way before.
    Link(Option<PeersLink>),
    Stop,
}

/// What the proxy reads of the core's, and where it tells the core what happens.
#[derive(Clone)]
pub struct Wiring {
    pub serving: ServingCell,
    pub own: OwnStatus,
    pub may_leave: MayLeave,
    pub members: MembersCell,
    pub events: Sink,
    pub news: NewsSink,
    pub gate: Gate,
    pub lan: LanCell,
}

/// Starts the thread `proxy` with its runtime. Serves nothing until a listener is opened
/// and called.
pub fn start(wiring: Wiring, limits: Limits) -> io::Result<Proxy> {
    let runtime = runtime::Builder::new_current_thread().enable_io().enable_time().build()?;
    let (orders, received) = mpsc::unbounded_channel();
    let app = App::new(wiring, limits);
    // Whatever still runs when `serve` returns is dropped, connections included.
    let thread = thread::Builder::new()
        .name("proxy".into())
        .spawn(move || run_out(runtime, serve(received, app)))?;
    Ok(Proxy(Arc::new(Running {
        orders,
        thread: Mutex::new(Some(thread)),
        listen_trouble: ListenTrouble::default(),
        #[cfg(test)]
        opened: Mutex::default(),
    })))
}

impl Endpoint for Proxy {
    fn open(&self, port: u16) -> Result<Opened, PortProblem> {
        let listener = match StdListener::bind(("127.0.0.1", port))
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        {
            Ok(listener) => listener,
            Err(e) => {
                self.say_listen_failure(
                    ListenPlace::Loopback,
                    format!("proxy: cannot listen on 127.0.0.1:{port}: {e}"),
                );
                return Err(PortProblem::of(&e));
            }
        };
        self.listen_works(ListenPlace::Loopback);
        #[cfg(test)]
        self.0.opened.lock().unwrap().push(listener.local_addr().unwrap());
        let orders = self.0.orders.clone();
        Ok(Box::new(move || {
            // If the proxy has ended, the listener comes back in the error and is closed.
            orders.send(Order::Serve(listener)).ok();
        }))
    }

    fn open_lan(&self, port: u16) -> Result<(), LanOpenFailure> {
        if self.wide_port() == Some(port) {
            return Ok(());
        }
        #[cfg(not(windows))]
        {
            // First see whether 0.0.0.0 can be had beside 127.0.0.1. Linux does not allow it
            // while 127.0.0.1 has the port, but where it does there is no need to close it.
            if let Ok(wide) = listen_on(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port) {
                self.listen_works(ListenPlace::Any);
                #[cfg(test)]
                self.note(&wide);
                return self
                    .add_wide(wide)
                    .map_err(|lan| LanOpenFailure { lan, loopback: None });
            }
            let previous = self
                .drop_all()
                .map_err(|lan| LanOpenFailure { lan, loopback: None })?;
            let wide = match listen_on(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port) {
                Ok(wide) => {
                    self.listen_works(ListenPlace::Any);
                    wide
                }
                Err(e) => {
                    self.say_listen_failure(
                        ListenPlace::Any,
                        format!("proxy: cannot listen on 0.0.0.0:{port}: {e}"),
                    );
                    let problem = PortProblem::of(&e);
                    let loopback = match previous {
                        Some(previous) => self.restore_narrow(previous).err(),
                        None => None,
                    };
                    return Err(LanOpenFailure { lan: problem, loopback });
                }
            };
            #[cfg(test)]
            self.note(&wide);
            match self.add_wide(wide) {
                Ok(()) => Ok(()),
                Err(lan) => {
                    let loopback = match previous {
                        Some(previous) => self.restore_narrow(previous).err(),
                        None => None,
                    };
                    Err(LanOpenFailure { lan, loopback })
                }
            }
        }
        #[cfg(windows)]
        {
            // The narrow listener stays; the wide one comes beside it.
            let wide = match listen_on(IpAddr::V4(Ipv4Addr::UNSPECIFIED), port) {
                Ok(wide) => {
                    self.listen_works(ListenPlace::Any);
                    wide
                }
                Err(e) => {
                    self.say_listen_failure(
                        ListenPlace::Any,
                        format!("proxy: cannot listen on 0.0.0.0:{port}: {e}"),
                    );
                    return Err(LanOpenFailure { lan: PortProblem::of(&e), loopback: None });
                }
            };
            #[cfg(test)]
            self.note(&wide);
            self.add_wide(wide).map_err(|lan| LanOpenFailure { lan, loopback: None })
        }
    }

    fn close_lan(&self) -> Result<(), PortProblem> {
        #[cfg(windows)]
        {
            // The narrow listener stayed all along.
            let _ = self.drop_wide();
            Ok(())
        }
        #[cfg(not(windows))]
        {
            let (port, narrow_still_there) = self.drop_wide();
            let Some(port) = port else { return Ok(()) };
            if narrow_still_there {
                return Ok(());
            }
            self.restore_narrow(port)
        }
    }

    fn stop(&self) {
        self.0.stop();
    }
}

impl Proxy {
    /// Answers the members that come in through `link` from now on, and asks members through it, in
    /// place of the one before. The streams that came in through that one are dropped, with the
    /// requests on them, and so are those for statuses; what a member is just answering goes on
    /// until its stream ends. Without a link there are no members. Returns at once.
    pub fn link(&self, link: Option<PeersLink>) {
        // If the proxy has ended, the link comes back in the error and is dropped.
        self.0.orders.send(Order::Link(link)).ok();
    }

    #[cfg(not(windows))]
    #[allow(dead_code)] // used by the core's LAN commands
    fn restore_narrow(&self, port: u16) -> Result<(), PortProblem> {
        match listen_on(IpAddr::V4(Ipv4Addr::LOCALHOST), port) {
            Ok(narrow) => {
                self.listen_works(ListenPlace::Loopback);
                self.0
                    .orders
                    .send(Order::Serve(narrow))
                    .map_err(|_| PortProblem::Other)
            }
            Err(e) => {
                self.say_listen_failure(
                    ListenPlace::Loopback,
                    format!("proxy: cannot listen on 127.0.0.1:{port}: {e}"),
                );
                Err(PortProblem::of(&e))
            }
        }
    }

    #[allow(dead_code)] // used by the core's LAN commands
    fn add_wide(&self, wide: StdListener) -> Result<(), PortProblem> {
        let (done, reply) = std_mpsc::channel();
        self.0
            .orders
            .send(Order::AddWide(wide, done))
            .map_err(|_| PortProblem::Other)?;
        reply.recv().unwrap_or(Err(PortProblem::Other))
    }

    #[allow(dead_code)] // used by the core's LAN commands
    fn drop_wide(&self) -> (Option<u16>, bool) {
        let (done, reply) = std_mpsc::channel();
        if self.0.orders.send(Order::DropWide(done)).is_err() {
            return (None, false);
        }
        reply.recv().unwrap_or((None, false))
    }

    fn say_listen_failure(&self, place: ListenPlace, line: String) {
        if self.0.listen_trouble.accepts(place, &line) {
            eprintln!("{line}");
        }
    }

    fn listen_works(&self, place: ListenPlace) {
        self.0.listen_trouble.works(place);
    }

    #[allow(dead_code)] // used by the core's LAN commands
    fn wide_port(&self) -> Option<u16> {
        let (done, reply) = std_mpsc::channel();
        if self.0.orders.send(Order::WidePort(done)).is_err() {
            return None;
        }
        reply.recv().ok().flatten()
    }

    #[cfg(not(windows))]
    #[allow(dead_code)] // used by the core's LAN commands
    fn drop_all(&self) -> Result<Option<u16>, PortProblem> {
        let (done, reply) = std_mpsc::channel();
        self.0
            .orders
            .send(Order::DropAll(done))
            .map_err(|_| PortProblem::Other)?;
        reply.recv().map_err(|_| PortProblem::Other)
    }

    #[cfg(test)]
    fn note(&self, listener: &StdListener) {
        if let Ok(address) = listener.local_addr() {
            self.0.opened.lock().unwrap().push(address);
        }
    }
}

#[cfg(test)]
impl Proxy {
    /// The address of each listener opened so far, in order.
    pub fn opened(&self) -> Vec<std::net::SocketAddr> {
        self.0.opened.lock().unwrap().clone()
    }

    /// The listening failures that were said on standard error.
    pub fn listen_failures(&self) -> Vec<String> {
        self.0.listen_trouble.said()
    }

    /// Has it answer on a stream that is no TCP connection.
    pub fn talk(&self, stream: impl Io) {
        self.0.orders.send(Order::Talk(Box::new(stream), None)).ok();
    }

    /// Has it answer on a stream as if it came from `peer`.
    pub fn talk_from(&self, stream: impl Io, peer: SocketAddr) {
        self.0.orders.send(Order::Talk(Box::new(stream), Some(peer))).ok();
    }
}

impl Running {
    fn stop(&self) {
        // Held while waiting, so that a second caller too returns only at the end.
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = thread.take() {
            // Both fail only if the thread is already gone.
            self.orders.send(Order::Stop).ok();
            thread.join().ok();
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Accepts connections until told to stop.
async fn serve(mut orders: UnboundedReceiver<Order>, app: App) {
    let limits = app.limits;
    let router = router(app.clone());
    // What the link needs done. Dropping it drops the members' streams.
    let mut linked = JoinSet::new();
    let mut narrow: Option<TcpListener> = None;
    let mut wide: Option<TcpListener> = None;
    let places = Arc::new(Semaphore::new(limits.connections));
    let lan_places = Arc::new(Semaphore::new(limits.lan_connections));
    loop {
        tokio::select! {
            biased;
            order = orders.recv() => match order {
                Some(Order::Serve(new)) => match serve_on(new) {
                    Ok(new) => {
                        narrow = Some(new); // closes the ones before
                        wide = None;
                    }
                    Err(_) => {}
                },
                Some(Order::AddWide(new, done)) => {
                    let result = serve_on(new);
                    match result {
                        Ok(listener) => {
                            wide = Some(listener);
                            done.send(Ok(())).ok();
                        }
                        Err(problem) => {
                            done.send(Err(problem)).ok();
                        }
                    }
                }
                Some(Order::DropWide(done)) => {
                    let port = wide
                        .take()
                        .and_then(|listener| listener.local_addr().ok())
                        .map(|address| address.port());
                    done.send((port, narrow.is_some())).ok();
                }
                Some(Order::WidePort(done)) => {
                    let port = wide
                        .as_ref()
                        .and_then(|listener| listener.local_addr().ok())
                        .map(|address| address.port());
                    done.send(port).ok();
                }
                #[cfg(not(windows))]
                Some(Order::DropAll(done)) => {
                    let narrow_port = narrow
                        .take()
                        .and_then(|listener| listener.local_addr().ok())
                        .map(|address| address.port());
                    let wide_port = wide
                        .take()
                        .and_then(|listener| listener.local_addr().ok())
                        .map(|address| address.port());
                    done.send(narrow_port.or(wide_port)).ok();
                }
                #[cfg(test)]
                Some(Order::Talk(stream, peer)) => {
                    let Some(slot) = admit(&places, &lan_places, peer) else { continue };
                    let router = router.clone();
                    let socket = local(stream, &limits);
                    tokio::spawn(async move {
                        serve_connection(socket, limits, by(router), peer).await;
                        drop(slot);
                    });
                }
                Some(Order::Link(link)) => {
                    // Waited for, so that the core hears the end of each old status stream before
                    // anything that comes on a new one. Nothing in there keeps it waiting.
                    linked.shutdown().await;
                    app.link.set(None);
                    if let Some(PeersLink { peers, incoming }) = link {
                        let link = Arc::new(Link::new(peers));
                        app.link.set(Some(link.clone()));
                        linked.spawn(statuses::keep(link, app.members.clone(), app.news.clone()));
                        linked.spawn(members::answer(incoming, app.clone()));
                    }
                }
                Some(Order::Stop) | None => return,
            },
            (stream, peer) = accept(narrow.as_ref(), wide.as_ref()) => {
                let Some(slot) = admit(&places, &lan_places, Some(peer)) else { continue };
                let router = router.clone();
                stream.set_nodelay(true).ok(); // each piece of an answer goes out as it comes
                tokio::spawn(async move {
                    serve_connection(local(stream, &limits), limits, by(router), Some(peer)).await;
                    drop(slot);
                });
            }
        }
    }
}

/// A listener ready to be served.
fn serve_on(listener: StdListener) -> Result<TcpListener, PortProblem> {
    TcpListener::from_std(listener).map_err(|e| {
        eprintln!("proxy: cannot serve on the new listener: {e}");
        PortProblem::of(&e)
    })
}

/// A listener on `ip` and `port`, ready to be served.
#[allow(dead_code)] // used by the core's LAN commands
fn listen_on(ip: IpAddr, port: u16) -> io::Result<StdListener> {
    StdListener::bind((ip, port))
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
}

/// One place among all connections, and for the LAN's one of its own.
fn admit(
    places: &Arc<Semaphore>,
    lan_places: &Arc<Semaphore>,
    peer: Option<SocketAddr>,
) -> Option<(OwnedSemaphorePermit, Option<OwnedSemaphorePermit>)> {
    let place = places.clone().try_acquire_owned().ok()?;
    let lan_place = if peer.is_some_and(from_lan) {
        Some(lan_places.clone().try_acquire_owned().ok()?)
    } else {
        None
    };
    Some((place, lan_place))
}

/// The next connection; never, while there is no listener.
async fn accept(
    narrow: Option<&TcpListener>,
    wide: Option<&TcpListener>,
) -> (TcpStream, SocketAddr) {
    match (narrow, wide) {
        (None, None) => pending().await,
        (Some(listener), None) | (None, Some(listener)) => accept_on(listener).await,
        (Some(narrow), Some(wide)) => tokio::select! {
            accepted = accept_on(narrow) => accepted,
            accepted = accept_on(wide) => accepted,
        },
    }
}

async fn accept_on(listener: &TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        match listener.accept().await {
            Ok(accepted) => return accepted,
            Err(_) => sleep(ACCEPT_RETRY).await,
        }
    }
}

/// The socket of a program on this machine.
fn local<S: Io>(stream: S, limits: &Limits) -> Socket<S> {
    Socket::new(stream, limits.write_stall, limits.drain)
}

/// Has `router` make the answers of a connection.
fn by(router: Router) -> impl Fn(Request) -> RouterAnswer {
    let router = TowerToHyperService::new(router);
    move |request| router.call(request)
}

type RouterAnswer = <TowerToHyperService<Router> as Service<Request>>::Future;

/// Answers the requests of one connection with `answer`, one after the other, then closes it.
pub async fn serve_connection<A: Future<Output = Result<Response, Infallible>>>(
    socket: Socket<impl Io>,
    limits: Limits,
    answer: impl Fn(Request) -> A,
    peer: Option<SocketAddr>,
) {
    let on_lan = peer.is_some_and(from_lan);
    let watching = socket.clone();
    let answer = move |mut request: Request<Incoming>| {
        request.extensions_mut().insert(watching.written());
        if on_lan {
            request.extensions_mut().insert(FromLan);
        }
        answer(request.map(|body| Body::new(watching.watch(body))))
    };
    // An error is the client's doing: it left, stopped reading, or sent something that is
    // not HTTP.
    let serving = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.headers)
        .serve_connection(TokioIo::new(socket.clone()), service_fn(answer));
    socket.serve_while_there(serving).await;
}

/// What the routes share.
#[derive(Clone)]
pub struct App {
    pub serving: ServingCell,
    pub own: OwnStatus,
    pub may_leave: MayLeave,
    pub members: MembersCell,
    pub events: Sink,
    pub news: NewsSink,
    pub gate: Gate,
    pub lan: LanCell,
    /// The way to the members, while there is one.
    pub link: LinkCell,
    /// Which member has which conversation. It outlives the link: a member is the same on the next.
    pub remembered: Arc<Mutex<Remembered>>,
    pub limits: Limits,
    pub queues: Queues,
    pub bodies: Bodies,
    /// The members' part of `bodies`.
    pub members_bodies: Bodies,
    /// The id of the newest generation request; 0 before the first.
    pub last_id: Arc<AtomicU64>,
    /// When the proxy started: a Unix time in seconds.
    pub started: u64,
}

impl App {
    pub fn new(wiring: Wiring, limits: Limits) -> Self {
        let Wiring { serving, own, may_leave, members, events, news, gate, lan } = wiring;
        let bodies = Bodies::new(limits.bodies);
        Self {
            serving,
            own,
            may_leave,
            members,
            events,
            news,
            gate,
            lan,
            link: LinkCell::default(),
            remembered: Arc::default(),
            limits,
            queues: Queues::new(
                limits.waiting,
                limits.members_waiting,
                limits.one_member_waiting,
            ),
            members_bodies: bodies.part(limits.members_bodies),
            bodies,
            last_id: Arc::default(),
            started: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(1, |since| since.as_secs()),
        }
    }

    /// The members that could answer a request now.
    pub fn offers(&self) -> Vec<Offer> {
        self.link.get().map(|link| link.offers(&self.members.get())).unwrap_or_default()
    }
}

pub fn router(app: App) -> Router {
    // `get` alone would answer HEAD too.
    Router::new()
        .route("/health", get(health).head(not_found).options(preflight))
        .route("/v1/models", get(models).head(not_found).post(generate).options(preflight))
        .route("/v1/{*rest}", post(generate).options(preflight))
        .fallback(not_found)
        .method_not_allowed_fallback(not_found)
        // Last, so that it is around all of the above.
        .layer(middleware::from_fn_with_state(app.clone(), who_may_call))
        .with_state(app)
}

/// Marks a request that came in on a connection from another machine.
#[derive(Clone, Copy)]
struct FromLan;

/// Lets through programs on this machine and pages served from it, on every route, but nothing that
/// this app itself has sent.
async fn who_may_call(State(app): State<App>, request: Request, next: Next) -> Response {
    if request.extensions().get::<FromLan>().is_some() {
        return from_lan_call(app, request, next).await;
    }
    if let Some(answer) = came_back(&app, &request) {
        return answer;
    }
    let headers = request.headers();
    let origin = match only_value(headers, header::ORIGIN) {
        Ok(origin) => check_origin(origin),
        Err(Unreadable) => OriginCheck::Forbidden,
    };
    let from_here = only_value(headers, header::HOST).is_ok_and(host_allowed);

    let answer = if !from_here {
        forbidden("This endpoint is reached as 127.0.0.1, localhost or [::1]", "forbidden_host")
    } else if origin == OriginCheck::Forbidden {
        forbidden("Pages from this origin may not use this endpoint", "forbidden_origin")
    } else {
        next.run(request).await
    };
    with_origin(answer, origin)
}

/// A connection from another machine: the key, unless this is the question before a request; with
/// the key, any `Host` and any `Origin`.
async fn from_lan_call(app: App, request: Request, next: Next) -> Response {
    if request.method() != Method::OPTIONS && !app.lan.lets_in(request.headers()) {
        return needs_key();
    }
    if let Some(answer) = came_back(&app, &request) {
        return answer;
    }
    let origin = match only_value(request.headers(), header::ORIGIN) {
        Ok(origin) => check_any_origin(origin),
        Err(Unreadable) => OriginCheck::Forbidden,
    };
    let answer = if origin == OriginCheck::Forbidden {
        forbidden("Pages from this origin may not use this endpoint", "forbidden_origin")
    } else {
        next.run(request).await
    };
    with_origin(answer, origin)
}

fn with_origin(mut answer: Response, origin: OriginCheck) -> Response {
    if let OriginCheck::Allowed(origin) = origin
        && let Ok(origin) = HeaderValue::try_from(origin)
    {
        let headers = answer.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    answer
}

/// The refusal of a request from another machine that has not brought the key.
fn needs_key() -> Response {
    let message = "This endpoint needs its key.";
    let body = errors::error_body(message, "invalid_request_error", "invalid_api_key");
    let mut answer = json(StatusCode::UNAUTHORIZED, body);
    answer
        .headers_mut()
        .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
    closing(answer)
}

/// A header that is there more than once, or is not plain text.
pub(super) struct Unreadable;

/// The value of a header that may be there once at most.
pub(super) fn only_value(headers: &HeaderMap, name: HeaderName) -> Result<Option<&str>, Unreadable> {
    let mut values = headers.get_all(name).iter();
    match (values.next(), values.next()) {
        (None, _) => Ok(None),
        (Some(value), None) => value.to_str().map(Some).map_err(|_| Unreadable),
        (Some(_), Some(_)) => Err(Unreadable),
    }
}

/// Written without reading the request's body.
fn forbidden(message: &str, code: &str) -> Response {
    let body = errors::error_body(message, "invalid_request_error", code);
    closing(json(StatusCode::FORBIDDEN, body))
}

async fn health() -> Response {
    json(StatusCode::OK, r#"{"status":"ok"}"#.into())
}

async fn models(State(app): State<App>) -> Response {
    let served = served(&app.serving.get(), &app.offers());
    json(StatusCode::OK, errors::models_list(&served, app.started))
}

pub async fn not_found(request: Request) -> Response {
    let message = "There is nothing at this address";
    let body = errors::error_body(message, "invalid_request_error", "not_found");
    unread(&request, json(StatusCode::NOT_FOUND, body))
}

/// Tells a page what it may send. `who_may_call` has checked the origin and adds it.
async fn preflight(headers: HeaderMap) -> Response {
    let mut answer = StatusCode::NO_CONTENT.into_response();
    if !headers.contains_key(header::ORIGIN) {
        return answer; // a program, which needs no leave
    }
    let allow = answer.headers_mut();
    allow.insert(
        header::ACCESS_CONTROL_ALLOW_METHODS,
        HeaderValue::from_static("GET, POST, OPTIONS"),
    );
    for asked in headers.get_all(header::ACCESS_CONTROL_REQUEST_HEADERS) {
        allow.append(header::ACCESS_CONTROL_ALLOW_HEADERS, asked.clone());
    }
    allow.insert(header::ACCESS_CONTROL_MAX_AGE, HeaderValue::from_static("600"));
    answer
}

pub fn json(status: StatusCode, body: String) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body).into_response()
}

/// An answer to a request whose body, if it has one, was left unread: what is left of it
/// would be in the way of a next request.
fn unread(request: &Request, answer: Response) -> Response {
    if request.body().is_end_stream() { answer } else { closing(answer) }
}

/// Makes this the last answer on its connection, and says so to the client.
pub fn closing(mut answer: Response) -> Response {
    answer.headers_mut().insert(header::CONNECTION, HeaderValue::from_static("close"));
    answer
}

#[cfg(test)]
mod tests {
    use super::{ListenPlace, ListenTrouble};

    #[test]
    fn a_listening_failure_is_said_once_for_each_address_until_it_changes_or_works_again() {
        let said = ListenTrouble::default();
        let loopback = "proxy: cannot listen on 127.0.0.1:4010: address in use";
        assert!(said.accepts(ListenPlace::Loopback, loopback));
        assert!(!said.accepts(ListenPlace::Loopback, loopback));
        let any = "proxy: cannot listen on 0.0.0.0:4010: address in use";
        assert!(said.accepts(ListenPlace::Any, any), "another address is said once too");
        assert!(!said.accepts(ListenPlace::Any, any));
        let other = "proxy: cannot listen on 127.0.0.1:4010: permission denied";
        assert!(said.accepts(ListenPlace::Loopback, other), "a new reason is said");
        said.works(ListenPlace::Loopback);
        assert!(said.accepts(ListenPlace::Loopback, other), "it is said again after it worked");
        assert!(!said.accepts(ListenPlace::Any, any), "loopback working keeps the other failure");
        said.works(ListenPlace::Any);
        assert!(said.accepts(ListenPlace::Any, any), "it is said again after its own address worked");
    }
}
