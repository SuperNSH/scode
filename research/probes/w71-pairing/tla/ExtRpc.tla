---- MODULE ExtRpc ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS MaxId, Ids

VARIABLES nextId, inflight, done, timedOut, applied, hostUp

vars == <<nextId, inflight, done, timedOut, applied, hostUp>>

TypeOK ==
  /\ nextId \in 0..MaxId
  /\ inflight \subseteq Ids
  /\ done \subseteq Ids
  /\ timedOut \subseteq Ids
  /\ applied \subseteq Ids
  /\ hostUp \in BOOLEAN

Init ==
  /\ nextId = 0
  /\ inflight = {}
  /\ done = {}
  /\ timedOut = {}
  /\ applied = {}
  /\ hostUp = TRUE

Issue ==
  /\ hostUp
  /\ nextId < MaxId
  /\ nextId + 1 \notin inflight
  /\ nextId + 1 \notin done
  /\ nextId + 1 \notin timedOut
  /\ nextId + 1 \notin applied
  /\ inflight' = inflight \cup {nextId + 1}
  /\ nextId' = nextId + 1
  /\ UNCHANGED <<done, timedOut, applied, hostUp>>

Respond(id) ==
  /\ hostUp
  /\ id \in inflight
  /\ id \notin timedOut
  /\ inflight' = inflight \ {id}
  /\ done' = done \cup {id}
  /\ UNCHANGED <<nextId, timedOut, applied, hostUp>>

Apply(id) ==
  /\ hostUp
  /\ id \in done
  /\ id \notin timedOut
  /\ id \notin applied
  /\ applied' = applied \cup {id}
  /\ UNCHANGED <<nextId, inflight, done, timedOut, hostUp>>

Timeout(id) ==
  /\ hostUp
  /\ id \in inflight
  /\ inflight' = inflight \ {id}
  /\ timedOut' = timedOut \cup {id}
  /\ UNCHANGED <<nextId, done, applied, hostUp>>

DropLate(id) ==
  /\ id \in timedOut
  /\ id \notin inflight
  /\ UNCHANGED <<nextId, inflight, done, timedOut, applied, hostUp>>

Crash ==
  /\ hostUp
  /\ hostUp' = FALSE
  /\ inflight' = {}
  /\ UNCHANGED <<nextId, done, timedOut, applied>>

Restart ==
  /\ ~hostUp
  /\ hostUp' = TRUE
  /\ UNCHANGED <<nextId, inflight, done, timedOut, applied>>

Stutter == UNCHANGED vars

Next == Issue \/ Crash \/ Restart \/ Stutter
        \/ \E id \in Ids : Respond(id) \/ Apply(id) \/ Timeout(id) \/ DropLate(id)

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Safety
DoneDisjointTimedOut == done \cap timedOut = {}
AppliedNotTimedOut == applied \cap timedOut = {}
AppliedIsDone == applied \subseteq done
CrashClearsInflight == ~hostUp => inflight = {}

====
