---- MODULE LspSync ----
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS MaxVer, Reqs

VARIABLES open, clientVer, serverVer, inflight, cancelled, respondedAt, applied

vars == <<open, clientVer, serverVer, inflight, cancelled, respondedAt, applied>>

TypeOK ==
  /\ open \in BOOLEAN
  /\ clientVer \in 0..MaxVer
  /\ serverVer \in 0..MaxVer
  /\ inflight \subseteq Reqs
  /\ cancelled \subseteq Reqs
  /\ respondedAt \in [Reqs -> 0..MaxVer]
  /\ applied \subseteq Reqs

Init ==
  /\ open = FALSE
  /\ clientVer = 0
  /\ serverVer = 0
  /\ inflight = {}
  /\ cancelled = {}
  /\ respondedAt = [r \in Reqs |-> 0]
  /\ applied = {}

Open ==
  /\ ~open
  /\ open' = TRUE
  /\ clientVer' = 1
  /\ serverVer' = 1
  /\ UNCHANGED <<inflight, cancelled, respondedAt, applied>>

Change ==
  /\ open
  /\ clientVer < MaxVer
  /\ clientVer' = clientVer + 1
  /\ UNCHANGED <<open, serverVer, inflight, cancelled, respondedAt, applied>>

DidChange ==
  /\ open
  /\ serverVer < clientVer
  /\ serverVer' = clientVer
  /\ UNCHANGED <<open, clientVer, inflight, cancelled, respondedAt, applied>>

Request(r) ==
  /\ open
  /\ r \notin inflight
  /\ r \notin applied
  /\ inflight' = inflight \cup {r}
  /\ UNCHANGED <<open, clientVer, serverVer, cancelled, respondedAt, applied>>

Cancel(r) ==
  /\ r \in inflight
  /\ cancelled' = cancelled \cup {r}
  /\ inflight' = inflight \ {r}
  /\ UNCHANGED <<open, clientVer, serverVer, respondedAt, applied>>

\* A response records the client revision it was produced for.
Respond(r) ==
  /\ r \in inflight
  /\ respondedAt' = [respondedAt EXCEPT ![r] = clientVer]
  /\ UNCHANGED <<open, clientVer, serverVer, inflight, cancelled, applied>>

\* Apply only a response that answers the current revision.
Apply(r) ==
  /\ r \in inflight
  /\ r \notin cancelled
  /\ respondedAt[r] = clientVer
  /\ inflight' = inflight \ {r}
  /\ applied' = applied \cup {r}
  /\ UNCHANGED <<open, clientVer, serverVer, cancelled, respondedAt>>

DropLate(r) ==
  /\ r \in cancelled
  /\ r \notin inflight
  /\ UNCHANGED <<open, clientVer, serverVer, inflight, cancelled, respondedAt, applied>>

Close ==
  /\ open
  /\ open' = FALSE
  /\ inflight' = {}
  /\ cancelled' = {}
  /\ UNCHANGED <<clientVer, serverVer, respondedAt, applied>>

Stutter == UNCHANGED vars

Next == Open \/ Change \/ DidChange \/ Close \/ Stutter
        \/ \E r \in Reqs : Request(r) \/ Cancel(r) \/ Respond(r) \/ Apply(r) \/ DropLate(r)

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Safety
ServerNotAhead == serverVer <= clientVer
AppliedWasAnswered == applied \subseteq { r \in Reqs : respondedAt[r] > 0 }
NoApplyAfterCancel == applied \cap cancelled = {}
ClosedHasNoInflight == ~open => inflight = {}

====
