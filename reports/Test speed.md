# Test speed: where the time goes, and what to do

Review of 2026-12-30, on commit `b07a475`. No test, product code or workflow was changed. **M** = measured,
**E** = estimated. All figures come from the Linux build VM (14 cores, 23 GB, idle otherwise). Nothing was measured
on Windows.

## Done since: steps 1 to 3 and the repairs (2026-12-30)

| | Before | Now (M) |
|---|---|---|
| Linux, everything | 226 s | 111, 113 and 111 s |
| Linux, `--profile fast` | none | 17 s, 1748 tests |
| Windows, everything | not measured | 315 to 352 s, three runs, another build beside each |
| Windows, `cargo fast` | none | 26 s, 1723 tests |

The 22 slow tests are in modules named `slow`; none was lost. Five unstable tests were repaired at their cause, all of them in
the tests. Failures under the same load, before and after:

| Test | Runs each | Before | After |
|---|---|---|---|
| "it is being written" in `life/tests.rs` | 1500 | 310 | 0 |
| `a_relay_that_friends_are_behind_too_...` | 120 | 76 | 0 |
| `a_relay_that_has_moved_is_held_...` | 84 | 16 | 0 |
| a lost port, provoked: all begin at the same one | 280 | 12 | 0 |
| `a_peer_that_does_not_answer_is_waited_for_5_s` | 520 | 0 | 0 |

The last one never failed by itself. With the order to freeze held back by 300 ms it failed before and passes now.
In one of the last three Linux runs `a_search_goes_on_while_the_network_changes` failed, for a reason not known; it is in
`TODO.md`. Step 4 waits for the server mode. The rest of this report is as it was written before.

## The answer

The tests are slow because they wait, not because they compute. All 1997 together need 760 s of processor time but
2960 s of waiting and computing; 14 run at once, so the run takes 226 s with the processors mostly idle.

| Step, in this order | Everything, Linux | Fast tests | Effort | What is no longer proven |
|---|---|---|---|---|
| Today | 226 s M | none defined | | |
| 1. Weights in `.config/nextest.toml`, no code | **112 s M** | | one small file | nothing |
| 2. A fast selection by module path, no code | | **54 s M** (`cargo test`: 62 s M) | two small files | nothing: the rest runs before a merge |
| 3. Move 22 slow tests out of the fast selection | | **17 s M** | small, test files only | the same |
| 4. The node's times as test settings | about 60 s E | | medium, about 45 tests | that the shipped values work together; see "What would help" |
| 5. Repair the unstable tests | | | small each | nothing |

Steps 1 to 3 give most of the gain at almost no risk. Mocks and a paused clock are **not** the way for the node
tests: a paused clock gained nothing in a trial, and a transport in memory would remove no wait.

## 1. Where the time goes

**Compiling** (M, once each): 36 s for a new worktree with a warm shared cache, 33 s for the `mesh-net` tests after
an edit there, 0.5 s without a change. After step 3 compiling takes longer than the fast tests.

**Running everything** (M):

| How | Elapsed | Failed |
|---|---|---|
| nextest, 14 at once (its default), twice | 226.6 and 224.0 s | 0 |
| the same by a script that notes processor time | 226.5 s | 0 |
| nextest, 28 at once | 156 s | 2 |
| nextest, 56 at once | 148 s | 3 |
| nextest, 112 at once | 153 s | 23 |
| nextest with weights (step 1), three times | 111.9, 112.6, 112.7 s | 0, 0, 1 |
| `cargo test --workspace`, as on Windows and in CI | 280 s | 0 |

Simply running more at once fails, because the tests that compute then starve the ones that wait. The failure with
weights is `a_relay_that_has_moved_is_held_and_remembered_where_it_is_now`, already on the unstable list. Three runs
cannot tell whether weights make it more frequent.

**How concentrated it is** (M, first run): 29 tests make up 50 % of the 2960 s, **92 make up 80 %**, 161 make up 90 %.
1462 tests take less than 0.1 s each. Two runs differed by more than 2 s in only 6 tests, but by up to 30 s in
those: `friends_meet_again_while_no_server_knows_the_key` took 32 s, then 2 s.

Simulated from these times, 14 at once (E): 211 s for all, 103 s without the 30 tests of 30 s and more, 50 s without
the 77 of 10 s and more, 16 s without the 195 of 2 s and more. The longest test, 92 s, is the floor for any amount of parallel running.

| Module | Tests | Sum of times | Longest |
|---|---|---|---|
| `mesh-net` `node::tests` (real nodes) | 160 | 2143 s | 92 s |
| `whole_machines` (app, proxy and node) | 36 | 208 s | 33 s |
| `tests/test_net.rs` and `tests/ask_answer.rs` | 33 | 118 s | 21 s |
| everything else | 1768 | 490 s | 58 s |

Within `node::tests`, `streams` (404 s) and `joining` (399 s) lead.

**No test was found that needs the internet.** Nodes use `Options::on_test_net` or `on_loopback`; the public addresses
in tests are only text. This was read in the code, not proven by running without a network.

## 2. Why they wait

The 47 tests of 20 s and more (1899 s, 64 % of the total), sorted by reading their code. Paths are under
`crates/mesh-net/src/node/tests/` unless said otherwise.

| Cause | Tests | Sum | Examples |
|---|---|---|---|
| A fixed time in which something must **not** happen | 17 | 817 s | `memory.rs:279` (90 s), `../tests.rs:535` (60 s), `joining.rs:111` and `:715` (40 s), `streams.rs:666` (45 s), `:574` (17 s) and the 35 s after it, `changes.rs:124` (12 + 35 s), `direct.rs:285` `stays_with_one_link` (35 s, used by several, twice in a row in `shared.rs:377` and `:382`) |
| A product time really waited for | 27 | 980 s | pings every 15 s that fail after 20 s: `streams.rs:786`, `:864`, `joining.rs:620`; retry after 30 s: `changes.rs:318`, `ways.rs:57`, `direct.rs:202`; idle after 20 s: `../tests.rs:508`; lookup every 20 s: `joining.rs:136`, `:227` |
| Computing | 2 | 81 s | `src/proxy/body/tests.rs:1255`, `crates/mesh-net/src/book/tests.rs:1936` |
| Repeats until chance has shown both outcomes | 1 | 21 s | `src/whole_machines/engines.rs:202` |

**Not** main causes: starting nodes (two that meet take about 2 s), looking again at intervals (mostly every 5 to
200 ms), and locks (only `CHILDREN`, `src/whole_machines.rs:50`; under nextest each test has its own process anyway).

The slow tests outside the network are different: they compute, in code without optimisation. Of the 1768 fast ones, 22
take about 5 s or more. Most send bodies of 8 to 16 MiB through the parser or simulate thousands of machines. A few
wait: four in `src/network/life/tests.rs` (`:693`, `:1132`, `:1152`, `:1204`) for `STOP_WITHIN` = 5 s, and
`src/core/tests/network/machines.rs:117`, which starts 5 s short of a 45 s limit.

## 3. What would help

**Weights (step 1), measured.** 42 places; a waiting test takes one, any other takes three, so at most 14 compute.
Long groups begin first. The numbers fit 14 cores and would need others elsewhere. The file as tried:

```toml
[profile.default]
test-threads = 42
[[profile.default.overrides]]
filter = '(package(mesh-net) and (test(/^node::tests::/) or binary(test_net))) or test(/^whole_machines::/) or binary(ask_answer)'
priority = 50
threads-required = 1
[[profile.default.overrides]]
filter = 'all()'
threads-required = 3
```

**The node's times as settings (step 4), tried on seven tests.** `TestSwitches` already has `idle` and `pings_every`,
so the pattern exists. With idle 2 s, a ping every 1 s that fails after 2 s, and the tests' own waits cut to match, all
seven passed, once each. Five of them:

| Test | Today | Trial (M) |
|---|---|---|
| `unneeded_connections_are_closed` | 61 s | 7.5 s |
| `a_stream_on_which_nothing_happens_lasts` | 45 s | 5.3 s |
| `connections_that_serve_nothing_are_closed` | 21 s | 3.1 s |
| `a_silent_peer_that_was_sent_a_lot_is_lost` | 75 s | 31 s |
| `a_relay_that_falls_silent_is_replaced` | 70 s | 25 s |

The slow ones still wait for some other fixed time; the retry and lookup schedules need settings too. To see how far
this can go, the clock of whole test processes was made to run four times faster (a throwaway shim on the VM, Linux
only): the 229 real tests took **56 s** at 14 at once, their sum fell from 2470 to 723 s, and 228 passed. The one that
failed, `somebody_else_who_answers_does_not_keep_a_friend_behind_a_relay_away`, was not looked into.

- *Risk*: a margin of 5 s becomes one of about 1 s, so a loaded PC fails sooner. Shorten the product's times and the
  waits for "nothing happens", but keep generous limits on "it must happen by".
- *No longer proven*: that the shipped values fit each other and the library's own times. Keep one real test for each
  long time (idle, ping, retry), and check the constants against each other in a unit test.

**Tokio's paused clock: no, for the node.** Tried on three node tests: they passed and took as long as before (21.1
against 20.9 s). The node reads the standard clock (`node/mod.rs:469`), and libp2p's ping, idle and relay timers run on
`futures-timer`; the paused clock moves neither. It works where no node is involved, and is used there already
(`dht/codec.rs`, `engines/address.rs`, `src/proxy/tests` and others).

**A transport in memory: no.** `MemoryTransport` is in the libp2p version we use, but the waits come from timers, not
from sockets. The tests would lose TCP against QUIC, ports and hole punches, and gain perhaps a second each (E).
`libp2p-swarm-test` would be a new dependency; which version fits was not checked.

**Decision logic without a node: largely done.** `book`, `networks`, `quiet`, `change`, `relays`, `punch`,
`announces`, `bootstrap` and `schedule` have 280 such tests with a clock of their own. That is what makes it safe
to run the real ones less often.

**The 22 slow fast-set tests (step 3).** Moving them out takes the fast run from 54 to 16.7 s (M). Better still for some:

- `sixteen_mib_take_little_more_than_twice_that` alone keeps the fast run at 49 s. It checks a ratio, so a smaller body
  in the fast set and 16 MiB before a merge would do.
- The four that wait for `STOP_WITHIN` need it as a setting; the one in `machines.rs` can start 1 s short of its limit.

**Optimised test builds: no.** `opt-level = 1` for the `mesh-net` tests took their fast part from 19 to 14.5 s, but the
first build took 92 s.

**Sharing servers** is done where it is easy (`NET`, `src/whole_machines.rs:71`). More would save little (E), and only
under `cargo test`.

## 4. Which tests must stay real

Real means two nodes, over real sockets. Only these can show:

- **Hole punches and one link per pair**: `direct.rs`, `shared.rs`, `both_dial_at_once_and_one_link_stays`. They depend
  on the order in which two systems' dials arrive.
- **A peer that falls silent with full buffers**, over TCP and QUIC: `streams.rs:786`, `:864`, `:873`.
- **What really goes over the wire**: `addresses.rs`, `strangers.rs`, `what_servers_hold_of_a_node_is_sealed`.
- **Meeting, leaving, returning**: `joining.rs`, and the tests of `memory.rs` and `changes.rs` where friends meet again.
- **The whole app**: `whole_machines`, `tests/ask_answer.rs`, `tests/test_net.rs`.

These repeat a rule that a simulated test already covers, so they are the first to shorten. This was judged from names
and descriptions; compare the assertions before removing any. The recommendation is to shorten, not to remove.

| Real test | Simulated test of the same rule |
|---|---|
| `connections_that_serve_nothing_are_closed` | `quiet.rs`: `what_serves_nothing_is_closed_after_20_s` |
| `the_lesser_link_stays_if_the_better_one_goes` | `networks`: `a_spared_connection_stays_if_the_better_one_goes` |
| `a_peer_that_never_answers_is_disconnected` | `networks`: `no_answer_in_ten_seconds_is_none`, `every_connection_to_an_unproven_peer_is_closed` |
| `no_direct_path_counts_failed_punches_and_backs_off` | `book`: `failed_punch_closes_the_relay_and_counts` |
| `announces_again_when_its_relays_change` | `announces.rs`: `a_burst_of_changes_gives_one_announce_10_s_after_the_last` |
| `members_that_dial_each_other_at_once_go_direct` | `punch.rs`; its own comment says that the real one misses the fault 3 times in 4 |

## 5. How to separate them

| Way | Plain `cargo test` on Windows | Against it |
|---|---|---|
| **Module path** (`--skip`, nextest filter) | works today, no change to any test | the names must be kept |
| `#[ignore]` | works | the default run would no longer be everything; `--include-ignored` would also start the two tests ignored today, one of which opens a window |
| A cargo feature | works | two builds; what is not compiled by default breaks unseen |
| nextest profile alone | not installed there | Linux only |
| Files in `tests/` | works | the 160 node tests use private parts of the crate |

**Recommended: the module path**, with everything as the default, so that nobody leaves tests out by accident. The real
tests already sit in `node::tests::`, `whole_machines::` and `tests/`. The 22 slow ones would go into modules named
`slow`. Then:

- Linux: a nextest profile `fast` whose `default-filter` is `not (...)` around the filter above, plus
  `not test(/::slow::/)`. Tried without the `slow` part: 1768 tests, 54.5 s.
- Windows: an alias `fast` in `.cargo/config.toml` for `cargo test --workspace --lib --bins -- --skip node::tests::
  --skip whole_machines:: --skip slow::`. The command was measured without `slow`: 62 s, 1750 tests. An alias with
  `--skip` was checked on an empty project.

About 60 tests of the fast set (`network::life`, `node::discovery`) also use servers on 127.0.0.1. They are quick
enough to stay.

## 6. When the real ones run

The owner has decided: fast tests while working; everything before each merge into `master`, on Linux and Windows;
everything on GitHub at each publication and on pull requests. The evidence supports that. Running them only on pull
requests would have left them unrun, as snapshots went straight to `main`. `ci.yml` already runs everything on pushes to
`main` and on pull requests, so it needs no new trigger.

| When | Command | Time |
|---|---|---|
| While working | one crate with a filter, or `fast` | 17 s M after step 3, plus compiling |
| Before a merge, Linux | `cargo nextest run --workspace --no-fail-fast` with step 1 | 112 s M, about 60 s E after step 4 |
| Before a merge, Windows | `cargo test --workspace --no-fail-fast` | 280 s M **on Linux**; Windows not measured |

`cargo test` runs one program after the other and does not know weights, so Windows gains little before step 4.
Running `node::tests::` by itself with `--test-threads 42` took 103 s instead of about 185 s for all of `mesh-net` (M,
Linux). GitHub's machines have fewer cores, so by default fewer tests run at once and the waiting weighs more: with 4 at
once, 12 minutes or more (E). A separate step for the node tests with more threads would help most there.

## 7. The unstable tests

| Test in `TODO.md` | Would the steps above cure it? |
|---|---|
| `a_relay_that_has_moved_is_held_...` | No. It failed here once in three weighted runs. It assumes an order (`memory.rs:533`): wait for the relay instead of asserting at once. |
| `a_peer_that_does_not_answer_is_waited_for_5_s` | No, but simple: `freeze_node` (`streams.rs:147`) returns before the node is frozen. The test servers' `freeze` already waits for an answer; do the same. |
| `a_relay_that_friends_are_behind_too_...` | Yes, if `ALONE_FOR` (3 s) becomes a setting and is made **longer** here. |
| "it is being written" in `life/tests.rs` | No. Hold `friends.disk()`, as `TODO.md` says. |
| `a_hole_punch_after_a_change_...`, `an_answer_arrives_after_..._over_tcp` | Probably helped by weights, as load is the suspect. Not shown. |
| `members_are_told_when_...`, `a_member_that_asks_before_...`, `it_says_truly_how_busy_...` | Unknown: the causes are not established. Shorter times could make them worse. |

Seen here and not on the list:

- `b_s_node_dies_mid_answer`, once, at 28 at once: "cannot use /ip4/127.0.0.1/udp/22501". `free_port` (`testnet.rs`)
  looks for a free port and lets it go before the server takes it, so another program can get it in between. More tests
  at once make this likelier. The server should try another port on its first start.
- `a_member_that_answers_without_end_...` (`src/proxy/tests/asking.rs:782`) and
  `whatever_is_pasted_is_dealt_with_at_once` failed only when too many tests computed at once. Weights prevent that.
