---- MODULE SaveWatch ----
EXTENDS Naturals, TLC

CONSTANTS MaxRev

VARIABLES bufRev, savedRev, diskRev, baseRev, conflict, consented,
          lastOverwrote, lastConsented

vars == <<bufRev, savedRev, diskRev, baseRev, conflict, consented,
         lastOverwrote, lastConsented>>

TypeOK ==
  /\ bufRev \in 0..MaxRev
  /\ savedRev \in 0..MaxRev
  /\ diskRev \in 0..MaxRev
  /\ baseRev \in 0..MaxRev
  /\ conflict \in BOOLEAN
  /\ consented \in BOOLEAN
  /\ lastOverwrote \in BOOLEAN
  /\ lastConsented \in BOOLEAN

Init ==
  /\ bufRev = 0
  /\ savedRev = 0
  /\ diskRev = 0
  /\ baseRev = 0
  /\ conflict = FALSE
  /\ consented = FALSE
  /\ lastOverwrote = FALSE
  /\ lastConsented = FALSE

dirty == bufRev # savedRev

Type ==
  /\ bufRev < MaxRev
  /\ bufRev' = bufRev + 1
  /\ UNCHANGED <<savedRev, diskRev, baseRev, conflict, consented,
                 lastOverwrote, lastConsented>>

\* A save records whether it overwrote an external change and whether the user consented.
Save ==
  /\ ~conflict
  /\ diskRev < MaxRev
  /\ lastOverwrote' = (diskRev # baseRev)
  /\ lastConsented' = consented
  /\ savedRev' = bufRev
  /\ diskRev' = diskRev + 1
  /\ baseRev' = diskRev + 1
  /\ conflict' = FALSE
  /\ consented' = FALSE
  /\ bufRev' = bufRev

ExternalWriteDirty ==
  /\ diskRev < MaxRev
  /\ dirty
  /\ diskRev' = diskRev + 1
  /\ conflict' = TRUE
  /\ consented' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<bufRev, savedRev, baseRev>>

ExternalWriteClean ==
  /\ diskRev < MaxRev
  /\ ~dirty
  /\ diskRev' = diskRev + 1
  /\ bufRev' = diskRev + 1
  /\ savedRev' = diskRev + 1
  /\ baseRev' = diskRev + 1
  /\ conflict' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<consented>>

KeepMine ==
  /\ conflict
  /\ consented' = TRUE
  /\ conflict' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<bufRev, savedRev, diskRev, baseRev>>

Reload ==
  /\ conflict
  /\ bufRev' = diskRev
  /\ savedRev' = diskRev
  /\ baseRev' = diskRev
  /\ conflict' = FALSE
  /\ consented' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<diskRev>>

Stutter == UNCHANGED vars

Next == Type \/ Save \/ ExternalWriteDirty \/ ExternalWriteClean \/ KeepMine \/ Reload \/ Stutter

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Safety
SavedNotAhead == savedRev <= bufRev
ConflictVisible == (diskRev # baseRev) /\ dirty /\ ~consented => conflict
\* The property the old invariant tried to state: no overwrite without consent.
NoUnconsentedOverwrite == lastOverwrote => lastConsented

====
