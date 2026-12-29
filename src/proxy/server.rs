//! The HTTP server: its thread, its listener, its connections, who may call, and the routes
//! it answers itself.

use std::convert::Infallible;
use std::future::pending;
use std::io;
use std::net::TcpListener as StdListener;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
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
use tokio::sync::Semaphore;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio::task::JoinSet;
use tokio::time::sleep;

use super::bodies::Bodies;
use super::choose::{Offer, served};
use super::contract::{
    Endpoint, MayLeave, MembersCell, NewsSink, Opened, OwnStatus, PeersLink, PortProblem,
    ServingCell, Sink,
};
use super::errors;
use super::gate::Gate;
use super::generate::{came_back, generate};
use super::members;
use super::origin::{OriginCheck, check_origin, host_allowed};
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
    /// The address of each listener opened so far, as the system gives it.
    #[cfg(test)]
    opened: Mutex<Vec<std::net::SocketAddr>>,
}

enum Order {
    /// Serve on this listener from now on, in place of the one before.
    Serve(StdListener),
    /// Answer on this stream too.
    #[cfg(test)]
    Talk(Box<dyn Io>),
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
        #[cfg(test)]
        opened: Mutex::default(),
    })))
}

impl Endpoint for Proxy {
    fn open(&self, port: u16) -> Result<Opened, PortProblem> {
        let listener = StdListener::bind(("127.0.0.1", port))
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .inspect_err(|e| eprintln!("proxy: cannot listen on 127.0.0.1:{port}: {e}"))
            .map_err(|e| PortProblem::of(&e))?;
        #[cfg(test)]
        self.0.opened.lock().unwrap().push(listener.local_addr().unwrap());
        let orders = self.0.orders.clone();
        Ok(Box::new(move || {
            // If the proxy has ended, the listener comes back in the error and is closed.
            orders.send(Order::Serve(listener)).ok();
        }))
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
}

#[cfg(test)]
impl Proxy {
    /// The address of each listener opened so far, in order.
    pub fn opened(&self) -> Vec<std::net::SocketAddr> {
        self.0.opened.lock().unwrap().clone()
    }

    /// Has it answer on a stream that is no TCP connection.
    pub fn talk(&self, stream: impl Io) {
        self.0.orders.send(Order::Talk(Box::new(stream))).ok();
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
    let mut listener: Option<TcpListener> = None;
    let places = Arc::new(Semaphore::new(limits.connections));
    loop {
        tokio::select! {
            biased;
            order = orders.recv() => match order {
                Some(Order::Serve(new)) => match TcpListener::from_std(new) {
                    Ok(new) => listener = Some(new), // closes the one before
                    Err(e) => eprintln!("proxy: cannot serve on the new listener: {e}"),
                },
                #[cfg(test)]
                Some(Order::Talk(stream)) => {
                    let socket = local(stream, &limits);
                    tokio::spawn(serve_connection(socket, limits, by(router.clone())));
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
            stream = accept(listener.as_ref()) => {
                let Ok(place) = places.clone().try_acquire_owned() else { continue };
                let router = router.clone();
                stream.set_nodelay(true).ok(); // each piece of an answer goes out as it comes
                tokio::spawn(async move {
                    serve_connection(local(stream, &limits), limits, by(router)).await;
                    drop(place);
                });
            }
        }
    }
}

/// The next connection; never, while there is no listener.
async fn accept(listener: Option<&TcpListener>) -> TcpStream {
    let Some(listener) = listener else { return pending().await };
    loop {
        match listener.accept().await {
            Ok((stream, _)) => return stream,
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
) {
    let watching = socket.clone();
    let answer = move |mut request: Request<Incoming>| {
        request.extensions_mut().insert(watching.written());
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
        let Wiring { serving, own, may_leave, members, events, news, gate } = wiring;
        let bodies = Bodies::new(limits.bodies);
        Self {
            serving,
            own,
            may_leave,
            members,
            events,
            news,
            gate,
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

/// Lets through programs on this machine and pages served from it, on every route, but nothing that
/// this app itself has sent.
async fn who_may_call(State(app): State<App>, request: Request, next: Next) -> Response {
    if let Some(answer) = came_back(&app, &request) {
        return answer;
    }
    let headers = request.headers();
    let origin = match only_value(headers, header::ORIGIN) {
        Ok(origin) => check_origin(origin),
        Err(Unreadable) => OriginCheck::Forbidden,
    };
    let from_here = only_value(headers, header::HOST).is_ok_and(host_allowed);

    let mut answer = if !from_here {
        forbidden("This endpoint is reached as 127.0.0.1, localhost or [::1]", "forbidden_host")
    } else if origin == OriginCheck::Forbidden {
        forbidden("Pages from this origin may not use this endpoint", "forbidden_origin")
    } else {
        next.run(request).await
    };

    if let OriginCheck::Allowed(origin) = origin
        && let Ok(origin) = HeaderValue::try_from(origin)
    {
        let headers = answer.headers_mut();
        headers.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        headers.append(header::VARY, HeaderValue::from_static("Origin"));
    }
    answer
}

/// A header that is there more than once, or is not plain text.
struct Unreadable;

/// The value of a header that may be there once at most.
fn only_value(headers: &HeaderMap, name: HeaderName) -> Result<Option<&str>, Unreadable> {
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
