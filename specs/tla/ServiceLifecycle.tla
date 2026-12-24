---------------------------- MODULE ServiceLifecycle ----------------------------
EXTENDS Integers, TLC, FiniteSets

\* C3 service lifecycle: spawn, request/reply, generation cancel, hide timer,
\* close, crash/deadline quarantine, explicit release, self-exiting reaper
\* (docs/ARCHITECTURE-EXTENSIONS.md 5.2 and 6; crates/scode-service/src/supervisor.rs).
\* Actions are named after the Rust functions they model:
\*   Spawn / Register     -> Supervisor::spawn / Supervisor::register (Closed -> Spawning -> Active)
\*   Request              -> Supervisor::request (one waiter per id; a request id is sent at most once)
\*   Reply                -> reader thread read_loop settles a waiter with a current-gen reply
\*   BumpGen              -> ServiceHandle::bump_gen (older waiters released with E_CANCELLED)
\*   DropStale            -> reader thread: a late reply with reply.gen < gen is dropped
\*   Hide / Show          -> Supervisor::hide / Supervisor::show (single-shot timer)
\*   HideTimer / Stop     -> timer thread ticks; at HiddenLimit the hidden service is stopped
\*   Close                -> Supervisor::close (socket EOF, kill_grace, killpg)
\*   Reaped               -> reader thread finish(): process reaped, kill_grace no longer pending
\*   Crash / Timeout      -> fault(): Quarantined, every waiter errored once, killpg
\*   ReleaseQuarantine    -> Supervisor::release_quarantine (the only way out of Quarantined)
\*   ReaperStart/ReaperExit -> timer thread exists while a process is running or a kill is pending
\*
\* Time: one tick = 10 s; HiddenLimit = 3 models the 30 s hidden-tab shutdown.
\* A request id is sent at most once (never replay); a waiter gets exactly one outcome.

CONSTANTS Docs, MaxGen, MaxReq, HiddenLimit

Ids == 1..MaxReq
Gens == 0..MaxGen
Ticks == 0..HiddenLimit
Live == {"Spawning", "Active", "Hidden"}
Running == {"Active", "Hidden"}

VARIABLES state, gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper

vars == <<state, gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

Init ==
  /\ state = [d \in Docs |-> "Closed"]
  /\ gen = [d \in Docs |-> 0]
  /\ timer = [d \in Docs |-> 0]
  /\ pending = [d \in Docs |-> {}]
  /\ inflight = [d \in Docs |-> {}]
  /\ sendCount = [d \in Docs |-> [id \in Ids |-> 0]]
  /\ reqGen = [d \in Docs |-> [id \in Ids |-> 0]]
  /\ deliveredGen = [d \in Docs |-> [id \in Ids |-> -1]]
  /\ errorCount = [d \in Docs |-> [id \in Ids |-> 0]]
  /\ unreleased = [d \in Docs |-> FALSE]
  /\ reaping = [d \in Docs |-> FALSE]
  /\ reaper = FALSE

Open(d) == state[d] \in Running

\* Every pending waiter gets exactly one structured error, the key is quarantined
\* (first reason wins) and the process group is killed (killpg).
Fault(d, why) ==
  /\ errorCount' = [errorCount EXCEPT ![d] = [id \in Ids |-> errorCount[d][id] + IF id \in pending[d] THEN 1 ELSE 0]]
  /\ pending' = [pending EXCEPT ![d] = {}]
  /\ inflight' = [inflight EXCEPT ![d] = {}]
  /\ state' = [state EXCEPT ![d] = "Quarantined"]
  /\ timer' = [timer EXCEPT ![d] = 0]
  /\ unreleased' = [unreleased EXCEPT ![d] = TRUE]
  /\ reaping' = [reaping EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<gen, sendCount, reqGen, deliveredGen, reaper>>

\* ---- actions ----

Spawn(d) ==
  /\ state[d] = "Closed"
  /\ state' = [state EXCEPT ![d] = "Spawning"]
  /\ UNCHANGED <<gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

\* register() starts the timer thread under the state lock before returning the handle.
Register(d) ==
  /\ state[d] = "Spawning"
  /\ state' = [state EXCEPT ![d] = "Active"]
  /\ reaper' = TRUE
  /\ UNCHANGED <<gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping>>

Request(d, id) ==
  /\ Open(d)
  /\ id \in Ids
  /\ sendCount[d][id] = 0
  /\ pending' = [pending EXCEPT ![d] = @ \cup {id}]
  /\ inflight' = [inflight EXCEPT ![d] = @ \cup {id}]
  /\ sendCount' = [sendCount EXCEPT ![d][id] = @ + 1]
  /\ reqGen' = [reqGen EXCEPT ![d][id] = gen[d]]
  /\ UNCHANGED <<state, gen, timer, deliveredGen, errorCount, unreleased, reaping, reaper>>

\* Current-generation reply reaches its waiter.
Reply(d, id) ==
  /\ id \in inflight[d]
  /\ id \in pending[d]
  /\ reqGen[d][id] = gen[d]
  /\ pending' = [pending EXCEPT ![d] = @ \ {id}]
  /\ inflight' = [inflight EXCEPT ![d] = @ \ {id}]
  /\ deliveredGen' = [deliveredGen EXCEPT ![d][id] = gen[d]]
  /\ UNCHANGED <<state, gen, timer, sendCount, reqGen, errorCount, unreleased, reaping, reaper>>

\* A late reply with reply.gen < gen is dropped on the reader thread; its waiter was
\* already released by BumpGen (or by a fault/close).
DropStale(d, id) ==
  /\ id \in inflight[d]
  /\ reqGen[d][id] < gen[d]
  /\ inflight' = [inflight EXCEPT ![d] = @ \ {id}]
  /\ UNCHANGED <<state, gen, timer, pending, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

BumpGen(d) ==
  /\ Open(d)
  /\ gen[d] < MaxGen
  /\ gen' = [gen EXCEPT ![d] = @ + 1]
  /\ pending' = [pending EXCEPT ![d] = {id \in pending[d] : reqGen[d][id] = gen[d] + 1}]
  /\ errorCount' = [errorCount EXCEPT ![d] = [id \in Ids |-> errorCount[d][id] + IF id \in pending[d] /\ reqGen[d][id] < gen[d] + 1 THEN 1 ELSE 0]]
  /\ UNCHANGED <<state, timer, inflight, sendCount, reqGen, deliveredGen, unreleased, reaping, reaper>>

Hide(d) ==
  /\ state[d] = "Active"
  /\ state' = [state EXCEPT ![d] = "Hidden"]
  /\ timer' = [timer EXCEPT ![d] = 0]
  /\ UNCHANGED <<gen, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

\* One tick (10 s) of the hidden timer.
HideTimer(d) ==
  /\ state[d] = "Hidden"
  /\ timer[d] < HiddenLimit
  /\ timer' = [timer EXCEPT ![d] = @ + 1]
  /\ UNCHANGED <<state, gen, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

Show(d) ==
  /\ state[d] = "Hidden"
  /\ state' = [state EXCEPT ![d] = "Active"]
  /\ timer' = [timer EXCEPT ![d] = 0]
  /\ UNCHANGED <<gen, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping, reaper>>

\* Close (tab closed or hidden timer expired): waiters released with E_CANCELLED, kill_grace armed.
Close(d) ==
  /\ Open(d)
  /\ state' = [state EXCEPT ![d] = "Closed"]
  /\ timer' = [timer EXCEPT ![d] = 0]
  /\ pending' = [pending EXCEPT ![d] = {}]
  /\ inflight' = [inflight EXCEPT ![d] = {}]
  /\ errorCount' = [errorCount EXCEPT ![d] = [id \in Ids |-> errorCount[d][id] + IF id \in pending[d] THEN 1 ELSE 0]]
  /\ reaping' = [reaping EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<gen, sendCount, reqGen, deliveredGen, unreleased, reaper>>

Stop(d) ==
  /\ state[d] = "Hidden"
  /\ timer[d] = HiddenLimit
  /\ Close(d)

Crash(d) ==
  /\ Open(d)
  /\ Fault(d, "crash")

Timeout(d, id) ==
  /\ Open(d)
  /\ id \in pending[d]
  /\ Fault(d, "deadline")

ReleaseQuarantine(d) ==
  /\ state[d] = "Quarantined"
  /\ state' = [state EXCEPT ![d] = "Closed"]
  /\ unreleased' = [unreleased EXCEPT ![d] = FALSE]
  /\ UNCHANGED <<gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, reaping, reaper>>

\* The reader thread has reaped the process (EOF exit, or kill_grace then killpg).
Reaped(d) ==
  /\ reaping[d]
  /\ state[d] \notin Live
  /\ reaping' = [reaping EXCEPT ![d] = FALSE]
  /\ UNCHANGED <<state, gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaper>>

\* A close or kill that races the timer thread's exit restarts it.
ReaperStart ==
  /\ ~reaper
  /\ \E d \in Docs: reaping[d]
  /\ reaper' = TRUE
  /\ UNCHANGED <<state, gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping>>

\* Zero idle: the timer thread exits once nothing is running and nothing is being reaped.
ReaperExit ==
  /\ reaper
  /\ \A d \in Docs: state[d] \notin Running /\ ~reaping[d]
  /\ reaper' = FALSE
  /\ UNCHANGED <<state, gen, timer, pending, inflight, sendCount, reqGen, deliveredGen, errorCount, unreleased, reaping>>

Stutter == UNCHANGED vars

Next ==
  \/ \E d \in Docs: (Spawn(d) \/ Register(d) \/ Hide(d) \/ Show(d) \/ Close(d) \/ Stop(d) \/ Crash(d) \/ BumpGen(d) \/ HideTimer(d) \/ ReleaseQuarantine(d) \/ Reaped(d))
  \/ \E d \in Docs, id \in Ids: (Request(d, id) \/ Reply(d, id) \/ DropStale(d, id) \/ Timeout(d, id))
  \/ ReaperStart \/ ReaperExit \/ Stutter

Spec == Init /\ [][Next]_vars
  /\ (\A d \in Docs: WF_vars(HideTimer(d)) /\ WF_vars(Stop(d)) /\ WF_vars(Reaped(d)))
  /\ WF_vars(ReaperExit)

\* ---- safety invariants ----

TypeOK ==
  /\ \A d \in Docs: state[d] \in {"Closed", "Spawning", "Active", "Hidden", "Quarantined"}
  /\ \A d \in Docs: gen[d] \in Gens /\ timer[d] \in Ticks
  /\ \A d \in Docs: pending[d] \subseteq Ids /\ inflight[d] \subseteq Ids /\ pending[d] \subseteq inflight[d]
  /\ \A d \in Docs, id \in Ids: reqGen[d][id] \in Gens /\ deliveredGen[d][id] \in Gens \cup {-1}
  /\ \A d \in Docs: reaping[d] \in BOOLEAN /\ unreleased[d] \in BOOLEAN
  /\ \A d \in Docs, id \in Ids: sendCount[d][id] \in 0..2 /\ errorCount[d][id] \in 0..2
  /\ reaper \in BOOLEAN

Sent(d) == {id \in Ids: sendCount[d][id] >= 1}
Errored(d) == {id \in Ids: errorCount[d][id] >= 1}

\* A waiter only exists for a request that was sent.
PendingWasSent == \A d \in Docs: \A id \in pending[d]: sendCount[d][id] = 1

\* A request id is sent at most once per document: nothing is ever replayed.
NoReplayWithoutRelease == \A d \in Docs, id \in Ids: sendCount[d][id] <= 1

\* A reply is only delivered for the generation its request was issued under.
StaleNeverDelivered == \A d \in Docs, id \in Ids: deliveredGen[d][id] # -1 => deliveredGen[d][id] = reqGen[d][id]

\* A faulted key leaves Quarantined only through ReleaseQuarantine.
QuarantineIsSticky == \A d \in Docs: unreleased[d] => state[d] = "Quarantined"

\* Every waiter is settled exactly once (one reply or one structured error).
SettledOnce == \A d \in Docs, id \in Ids: (IF deliveredGen[d][id] # -1 THEN 1 ELSE 0) + errorCount[d][id] <= 1

\* The timer thread exists whenever a process is running or a close/kill is pending.
ReaperOnlyWhenActive == \A d \in Docs: (state[d] \in Running \/ reaping[d]) => reaper

\* A document without a process has no waiters, no in-flight replies and no timer.
OneProcessPerDocument == \A d \in Docs: state[d] \notin Live => pending[d] = {} /\ inflight[d] = {} /\ timer[d] = 0

\* Only Hidden documents tick, never past HiddenLimit.
HiddenTimerBounded == \A d \in Docs: (state[d] # "Hidden" => timer[d] = 0) /\ timer[d] <= HiddenLimit

\* ---- liveness ----

\* A hidden tab is stopped (or shown again) within HiddenLimit ticks.
HiddenEventuallyStopped == \A d \in Docs: [](state[d] = "Hidden" => <>(state[d] # "Hidden"))

\* With nothing running and nothing to reap, the timer thread eventually exits (0 threads at idle).
ReaperEventuallyExits == []( [](\A d \in Docs: state[d] \notin Running /\ ~reaping[d]) => <> ~reaper )

=============================================================================
