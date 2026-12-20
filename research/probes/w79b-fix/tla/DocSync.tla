---- MODULE DocSync ----
EXTENDS Naturals, TLC

\* Editor value -> shadow mirror -> revision -> LSP server.

CONSTANTS MaxLen, MaxRev

VARIABLES editorLen, mirrorLen, rev, pending, serverRev, sendOk

vars == <<editorLen, mirrorLen, rev, pending, serverRev, sendOk>>

TypeOK ==
  /\ editorLen \in 0..MaxLen
  /\ mirrorLen \in 0..MaxLen
  /\ rev \in 0..MaxRev
  /\ pending \in BOOLEAN
  /\ serverRev \in 0..MaxRev
  /\ sendOk \in BOOLEAN

Init ==
  /\ editorLen = 0
  /\ mirrorLen = 0
  /\ rev = 0
  /\ pending = FALSE
  /\ serverRev = 0
  /\ sendOk = FALSE

Observe ==
  /\ editorLen < MaxLen
  /\ rev < MaxRev
  /\ editorLen' = editorLen + 1
  /\ mirrorLen' = mirrorLen
  /\ rev' = rev
  /\ pending' = TRUE
  /\ serverRev' = serverRev
  /\ sendOk' = FALSE

Drain ==
  /\ pending
  /\ rev < MaxRev
  /\ mirrorLen' = editorLen
  /\ rev' = rev + 1
  /\ pending' = FALSE
  /\ editorLen' = editorLen
  /\ serverRev' = serverRev
  /\ sendOk' = FALSE

Resync ==
  /\ rev < MaxRev
  /\ mirrorLen' = editorLen
  /\ rev' = rev + 1
  /\ pending' = FALSE
  /\ editorLen' = editorLen
  /\ serverRev' = serverRev
  /\ sendOk' = FALSE

Send ==
  /\ ~pending
  /\ rev > serverRev
  /\ serverRev' = rev
  /\ sendOk' = TRUE
  /\ UNCHANGED <<editorLen, mirrorLen, rev, pending>>

Stutter == UNCHANGED vars

Next == Observe \/ Drain \/ Resync \/ Send \/ Stutter

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Safety
MirrorNotAhead == mirrorLen <= editorLen
ServerNotAhead == serverRev <= rev
RevBounded == rev <= MaxRev
GapImpliesPending == mirrorLen < editorLen => pending
\* A send only happens with the mirror caught up; recorded at send time.
SendWasSynced == sendOk => mirrorLen = editorLen
EventuallyDrained == (pending ~> ~pending)

====
