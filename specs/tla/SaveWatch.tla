---- MODULE SaveWatch ----
EXTENDS Naturals, TLC

CONSTANTS MaxRev

VARIABLES bufRev, savedRev, diskRev, baseRev, conflict, consented,
          lastOverwrote, lastConsented, deleted

vars == <<bufRev, savedRev, diskRev, baseRev, conflict, consented,
         lastOverwrote, lastConsented, deleted>>

TypeOK ==
  /\ bufRev \in 0..MaxRev
  /\ savedRev \in 0..MaxRev
  /\ diskRev \in 0..MaxRev
  /\ baseRev \in 0..MaxRev
  /\ conflict \in BOOLEAN
  /\ consented \in BOOLEAN
  /\ lastOverwrote \in BOOLEAN
  /\ lastConsented \in BOOLEAN
  /\ deleted \in BOOLEAN

Init ==
  /\ bufRev = 0
  /\ savedRev = 0
  /\ diskRev = 0
  /\ baseRev = 0
  /\ conflict = FALSE
  /\ consented = FALSE
  /\ lastOverwrote = FALSE
  /\ lastConsented = FALSE
  /\ deleted = FALSE

dirty == bufRev # savedRev

Type ==
  /\ bufRev < MaxRev
  /\ bufRev' = bufRev + 1
  /\ UNCHANGED <<savedRev, diskRev, baseRev, conflict, consented,
                 lastOverwrote, lastConsented, deleted>>

\* A save records whether it overwrote an external change and whether the user consented.
Save ==
  /\ ~conflict
  /\ ~(deleted /\ ~consented)
  /\ diskRev < MaxRev
  /\ lastOverwrote' = (diskRev # baseRev)
  /\ lastConsented' = consented
  /\ savedRev' = bufRev
  /\ diskRev' = diskRev + 1
  /\ baseRev' = diskRev + 1
  /\ conflict' = FALSE
  /\ consented' = FALSE
  /\ deleted' = FALSE
  /\ bufRev' = bufRev

ExternalWriteDirty ==
  /\ diskRev < MaxRev
  /\ dirty
  /\ diskRev' = diskRev + 1
  /\ conflict' = TRUE
  /\ consented' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<bufRev, savedRev, baseRev, deleted>>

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
  /\ deleted' = FALSE
  /\ UNCHANGED <<consented>>

\* The file was deleted on disk (watcher Remove). Dirty buffers gain
\* a visible conflict and lose consent; clean buffers only record
\* the deletion (save then requires KeepMine consent).
Deleted ==
  /\ deleted' = TRUE
  /\ (dirty => (conflict' = TRUE /\ consented' = FALSE))
  /\ (~dirty => UNCHANGED <<conflict, consented>>)
  /\ UNCHANGED <<bufRev, savedRev, diskRev, baseRev,
                 lastOverwrote, lastConsented>>

KeepMine ==
  /\ (conflict \/ deleted)
  /\ consented' = TRUE
  /\ conflict' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<bufRev, savedRev, diskRev, baseRev, deleted>>

Reload ==
  /\ (conflict \/ deleted)
  /\ bufRev' = diskRev
  /\ savedRev' = diskRev
  /\ baseRev' = diskRev
  /\ conflict' = FALSE
  /\ consented' = FALSE
  /\ deleted' = FALSE
  /\ lastOverwrote' = lastOverwrote
  /\ lastConsented' = lastConsented
  /\ UNCHANGED <<diskRev>>

Stutter == UNCHANGED vars

Next == Type \/ Save \/ ExternalWriteDirty \/ ExternalWriteClean \/ Deleted \/ KeepMine \/ Reload \/ Stutter

Spec == Init /\ [][Next]_vars /\ WF_vars(Next)

\* Safety
SavedNotAhead == savedRev <= bufRev
ConflictVisible == (diskRev # baseRev) /\ dirty /\ ~consented => conflict
\* The property the old invariant tried to state: no overwrite without consent.
NoUnconsentedOverwrite == lastOverwrote => lastConsented

====
