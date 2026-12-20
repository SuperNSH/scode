---- MODULE SaveWatchMoves ----
(***************************************************************************)
(* W71 owner amendment (proposed text; specs/ is read-only for this wave), *)
(* W73 revision; W75 R-06 amends the equal-bytes branch; W77 R-08 guards the *)
(* Deleted step by ~deleted and lets KeepMine record consent on an absent   *)
(* file, as the as-built code does.                                         *)
(* Extends SaveWatch with the document path, the disk state of a small      *)
(* set of paths and the explicit-only external-rename contract:              *)
(*   - a document follows a rename only on an explicit Renamed(from = its    *)
(*     path, to), and never to a backup-shaped destination (the hold);       *)
(*   - W73 R-12(a): ExplicitRename keeps its source-presence guard           *)
(*     (`diskPath[docPath]`): a rename whose source is an already-deleted    *)
(*     document is not that document's rename and is not followed;           *)
(*   - W73 R-12(b): ExplicitRename and Follow observe the destination:       *)
(*     bytes equal to the document's last known bytes leave every revision   *)
(*     unchanged (a pure move keeps a recorded KeepMine, R-09) and settle a  *)
(*     deleted document's conflict to (diskRev # baseRev), the as-built      *)
(*     code's outcome (W75 R-06, NoStaleConflictAfterPureMoveFollow); other  *)
(*     bytes are an external write (ExternalWriteDirty / ExternalWriteClean);*)
(*   - an unexplained removal is surfaced: DeletedOnDisk + RescanNeeded +     *)
(*     one MoveCandidates offer per removal; it never moves the document;     *)
(*     a duplicate removal of an already-deleted document adds no first      *)
(*     offer and never touches conflict/consent (W77 R-08: a recorded        *)
(*     KeepMine survives every re-observation of the same removal);          *)
(*     a removal after a backup hold turns the hold into a plain      *)
(*     removal (`backupHeld' = FALSE`, rescan) whose list Reconcile re-offers *)
(*     only on change (W72-13 / R-10);                                        *)
(*   - Follow is an explicit user action onto a listed candidate or an       *)
(*     in-root, non-backup-shaped path; Dismiss only while deleted (R-10);   *)
(*   - Reconcile re-runs the bounded scan and re-offers only on change;       *)
(*   - every SaveWatch revision action is unchanged; `Deleted` is replaced    *)
(*     by UnexplainedRemoval, and the revision actions that need the file    *)
(*     (Save writes it, ExternalWrite*/Reload read it) are guarded by its    *)
(*     presence, which the as-built code already enforces (E_NOT_FOUND).      *)
(***************************************************************************)
EXTENDS SaveWatch

PATHS == {"p0", "p1", "p2"}
\* p2 is backup-shaped relative to the document (the vim `f.txt -> f.txt~` shape).
BackupShaped == {"p2"}
Root == {"p0", "p1"}
Content == {"A", "B"}
MaxOffers == 3

VARIABLES docPath, diskPath, content, rescanEmitted, offered, removals,
          firstOffers, reOffers, backupHeld, moved, dismissed

allVars == <<bufRev, savedRev, diskRev, baseRev, conflict, consented,
             lastOverwrote, lastConsented, deleted,
             docPath, diskPath, content, rescanEmitted, offered, removals,
             firstOffers, reOffers, backupHeld, moved, dismissed>>
movesVars == <<docPath, diskPath, content, rescanEmitted, offered, removals,
                firstOffers, reOffers, backupHeld, moved, dismissed>>

MovesTypeOK ==
  /\ docPath \in PATHS
  /\ diskPath \in [PATHS -> BOOLEAN]
  /\ content \in [PATHS -> Content]
  /\ rescanEmitted \in BOOLEAN
  /\ offered \subseteq PATHS
  /\ removals \in 0..MaxOffers
  /\ firstOffers \in 0..MaxOffers
  /\ reOffers \in 0..MaxOffers
  /\ backupHeld \in BOOLEAN
  /\ moved \in BOOLEAN
  /\ dismissed \in BOOLEAN

\* The document sits on p0 with content A; p1 is another in-root file carrying A;
\* the backup-shaped p2 does not exist yet.
MovesInit ==
  /\ docPath = "p0"
  /\ diskPath = [q \in PATHS |-> q # "p2"]
  /\ content = [q \in PATHS |-> "A"]
  /\ rescanEmitted = FALSE
  /\ offered = {}
  /\ removals = 0
  /\ firstOffers = 0
  /\ reOffers = 0
  /\ backupHeld = FALSE
  /\ moved = FALSE
  /\ dismissed = FALSE

\* The bounded scan's result: live, in-root, non-backup-shaped paths other
\* than the document's own whose content equals the document's last known
\* disk content.
Candidates == {q \in PATHS : q # docPath /\ diskPath[q] /\ q \in Root
                                /\ content[q] = content[docPath]}

\* Destination observation shared by ExplicitRename and Follow (W73 R-12(b)):
\* equal bytes keep every revision (a pure move) and, on a deleted document,
\* settle `conflict` to (diskRev # baseRev) exactly as RecreateSameBytes does
\* (W75 R-06: the code clears a stale conflict after a pure move, so the next
\* Save needs no KeepMine); other bytes are an external write of the document's
\* file. `before` is the document's path before the move.
ObservesDestination(before, to) ==
  /\ diskPath[to]
  /\ IF content[to] = content[before]
     THEN /\ UNCHANGED <<bufRev, savedRev, diskRev, baseRev, consented,
                         lastOverwrote, lastConsented>>
          /\ IF deleted THEN conflict' = (diskRev # baseRev) ELSE UNCHANGED conflict
     ELSE (ExternalWriteDirty \/ ExternalWriteClean)

\* An explicit Renamed(from = document path, to) to a non-backup-shaped
\* destination whose source is present: the document follows and observes
\* the destination. A source that is absent (the document already deleted)
\* disables the action: that rename is not this document's (R-12(a)).
ExplicitRename(to) ==
  /\ to \in PATHS \ {docPath}
  /\ to \notin BackupShaped
  /\ diskPath[docPath]
  /\ ObservesDestination(docPath, to)
  /\ diskPath' = [diskPath EXCEPT ![docPath] = FALSE, ![to] = TRUE]
  /\ docPath' = to
  /\ moved' = TRUE
  /\ backupHeld' = FALSE
  /\ deleted' = FALSE
  /\ rescanEmitted' = FALSE
  /\ offered' = {}
  /\ dismissed' = FALSE
  /\ UNCHANGED <<removals, firstOffers, reOffers, content>>

\* An explicit rename to a backup-shaped destination (vim/emacs backup save):
\* the document stays on its path, DeletedOnDisk while the source is absent.
ExplicitRenameToBackup(to) ==
  /\ to \in PATHS \ {docPath}
  /\ to \in BackupShaped
  /\ diskPath[docPath]
  /\ diskPath' = [diskPath EXCEPT ![docPath] = FALSE, ![to] = TRUE]
  /\ deleted' = TRUE
  /\ (dirty => (conflict' = TRUE /\ consented' = FALSE))
  /\ (~dirty => UNCHANGED <<conflict, consented>>)
  /\ backupHeld' = TRUE
  /\ UNCHANGED <<docPath, bufRev, savedRev, diskRev, baseRev, lastOverwrote,
                 lastConsented, rescanEmitted, offered, removals, firstOffers,
                 reOffers, moved, dismissed, content>>

\* The file at the document's path is gone with no explicit rename naming
\* it (the event may also be a duplicate for an already-deleted document).
\* Surfaced, never guessed: DeletedOnDisk, RescanNeeded, one first offer per
\* removal, the path unchanged. The Deleted step (dirty => conflict, no
\* consent) runs only on a document not already deleted (W77 R-08): a
\* re-observation of the same removal keeps conflict and consent.
UnexplainedRemoval ==
  /\ diskPath[docPath] \/ deleted
  /\ diskPath' = [diskPath EXCEPT ![docPath] = FALSE]
  /\ deleted' = TRUE
  /\ (dirty /\ ~deleted) => (conflict' = TRUE /\ consented' = FALSE)
  /\ (~dirty \/ deleted) => UNCHANGED <<conflict, consented>>
  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE
  /\ IF deleted
     THEN UNCHANGED <<offered, removals, firstOffers, reOffers>>
     ELSE /\ offered' = {q \in PATHS : q # docPath /\ diskPath'[q] /\ q \in Root
                                        /\ content[q] = content[docPath]}
          /\ removals < MaxOffers
          /\ removals' = removals + 1
          /\ firstOffers' = firstOffers + 1
          /\ UNCHANGED reOffers
  /\ UNCHANGED <<docPath, bufRev, savedRev, diskRev, baseRev, lastOverwrote,
                 lastConsented, moved, dismissed, content>>

\* The UI reconciles on RescanNeeded and on focus: the bounded scan re-runs
\* for every offered, undismissed deletion; re-offered only on change.
Reconcile ==
  /\ deleted
  /\ ~dismissed
  /\ offered' = Candidates
  /\ IF offered' # offered /\ reOffers < MaxOffers
     THEN reOffers' = reOffers + 1
     ELSE UNCHANGED reOffers
  /\ UNCHANGED <<docPath, diskPath, content, bufRev, savedRev, diskRev, baseRev,
                 conflict, consented, lastOverwrote, lastConsented, deleted,
                 rescanEmitted, removals, firstOffers, backupHeld, moved,
                 dismissed>>

\* The user answers Keep: the offer is withdrawn until the file reappears.
Dismiss ==
  /\ deleted
  /\ dismissed' = TRUE
  /\ offered' = {}
  /\ UNCHANGED <<docPath, diskPath, content, bufRev, savedRev, diskRev, baseRev,
                 conflict, consented, lastOverwrote, lastConsented, deleted,
                 rescanEmitted, removals, firstOffers, reOffers, backupHeld, moved>>

\* The user answers Follow: a listed candidate, or an in-root non-backup-shaped
\* path. Nothing is written; the document is no longer deleted and observes
\* the destination (R-12(b)): equal bytes keep bufRev and a recorded consent.
Follow(to) ==
  /\ deleted
  /\ diskPath[to]
  /\ (to \in offered \/ (to \in Root /\ to \notin BackupShaped))
  /\ ObservesDestination(docPath, to)
  /\ docPath' = to
  /\ moved' = TRUE
  /\ deleted' = FALSE
  /\ rescanEmitted' = FALSE
  /\ offered' = {}
  /\ dismissed' = FALSE
  /\ backupHeld' = FALSE
  /\ UNCHANGED <<diskPath, content, removals, firstOffers, reOffers>>

\* Another file's content changes (the bounded scan keys on content identity).
ExternalContent(q, c) ==
  /\ q \in PATHS \ {docPath}
  /\ c \in Content
  /\ content' = [content EXCEPT ![q] = c]
  /\ UNCHANGED <<docPath, diskPath, bufRev, savedRev, diskRev, baseRev, conflict,
                 consented, lastOverwrote, lastConsented, deleted, rescanEmitted,
                 offered, removals, firstOffers, reOffers, backupHeld, moved,
                 dismissed>>

\* The file reappears at the document's path with the same bytes while the
\* buffer is dirty: the deletion clears without a reload; a new removal is a
\* new offer.
RecreateSameBytes ==
  /\ deleted
  /\ dirty
  /\ ~diskPath[docPath]
  /\ diskPath' = [diskPath EXCEPT ![docPath] = TRUE]
  /\ deleted' = FALSE
  /\ conflict' = (diskRev # baseRev)
  /\ rescanEmitted' = FALSE
  /\ offered' = {}
  /\ UNCHANGED <<docPath, content, bufRev, savedRev, diskRev, baseRev, consented,
                 lastOverwrote, lastConsented, removals, firstOffers, reOffers,
                 backupHeld, moved, dismissed>>

\* SaveWatch's revision actions, each tied to the presence of the file the
\* as-built code requires (Save writes it, ExternalWrite*/Reload read it;
\* KeepMine only records the user's consent and needs no file), with the move
\* bookkeeping they imply. `Deleted` is gone: replaced by UnexplainedRemoval.
SaveNext ==
  \/ (Type /\ UNCHANGED movesVars)
  \/ /\ ~conflict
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
     /\ diskPath' = [diskPath EXCEPT ![docPath] = TRUE]
     /\ rescanEmitted' = FALSE
     /\ offered' = {}
     /\ UNCHANGED <<docPath, content, removals, firstOffers, reOffers, backupHeld,
                    moved, dismissed>>
  \/ (ExternalWriteDirty /\ diskPath[docPath] /\ UNCHANGED movesVars)
  \/ (ExternalWriteClean /\ diskPath[docPath] /\ UNCHANGED movesVars)
  \/ (KeepMine /\ UNCHANGED movesVars)
  \/ /\ (conflict \/ deleted)
     /\ diskPath[docPath]
     /\ bufRev' = diskRev
     /\ savedRev' = diskRev
     /\ baseRev' = diskRev
     /\ conflict' = FALSE
     /\ consented' = FALSE
     /\ deleted' = FALSE
     /\ lastOverwrote' = lastOverwrote
     /\ lastConsented' = lastConsented
     /\ offered' = {}
     /\ UNCHANGED <<diskRev, docPath, diskPath, content, rescanEmitted, removals,
                    firstOffers, reOffers, backupHeld, moved, dismissed>>
  \/ (Stutter /\ UNCHANGED movesVars)

MovesNext ==
  \/ SaveNext
  \/ \E to \in PATHS : ExplicitRename(to)
  \/ \E to \in PATHS : ExplicitRenameToBackup(to)
  \/ UnexplainedRemoval
  \/ Reconcile
  \/ Dismiss
  \/ \E to \in PATHS : Follow(to)
  \/ \E q \in PATHS, c \in Content : ExternalContent(q, c)
  \/ RecreateSameBytes

MovesSpec == Init /\ MovesInit /\ [][MovesNext]_allVars

(***************************************************************************)
(* Safety: a missing file is never a silent stay; the path changes only by *)
(* an explicit rename or an explicit follow; backup-shaped destinations    *)
(* are never followed; every unexplained removal is rescan-surfaced;       *)
(* candidates are live, in-root, non-backup same-content paths other than  *)
(* the document's own; no offer survives a present file.                   *)
(***************************************************************************)
NoSilentStay == ~diskPath[docPath] => deleted
PathFollowsOnlyExplicitly == (docPath # "p0") => moved
NeverFollowsBackup == docPath \notin BackupShaped
EveryUnexplainedRemovalRescans == (deleted /\ ~consented /\ ~backupHeld) => rescanEmitted
CandidatesAreStructural ==
  \A q \in offered : q # docPath /\ q \in Root /\ q \notin BackupShaped
NoOfferWhenPresent == ~deleted => offered = {}
\* Every emission (a first offer or a re-offer; the counters saturate at
\* MaxOffers to keep the state space finite) carries the bounded scan of that
\* state; withdrawals (Follow, Dismiss, reappearance) empty the list. Between
\* emissions the disk may drift until Reconcile re-runs the scan.
OffersCarryTheScan ==
  [][ (firstOffers' # firstOffers \/ reOffers' # reOffers) =>
      offered' = {q \in PATHS : q # docPath' /\ diskPath'[q] /\ q \in Root
                              /\ content'[q] = content'[docPath']} ]_allVars
\* Exactly one first offer per removal: a duplicate removal event (folder then
\* file, replay after watcher) adds no removal and no first offer; only
\* Reconcile re-offers, and only when the list changed.
OneFirstOfferPerRemoval == firstOffers = removals
\* W75 R-06: once a document was moved onto equal bytes and is present, no
\* conflict survives a pure move (the Save after Follow needs no KeepMine).
NoStaleConflictAfterPureMoveFollow ==
  ~(moved /\ ~deleted /\ conflict /\ diskRev = baseRev /\ ~consented)
\* W77 R-08: a consent recorded on a deleted, absent document survives every
\* re-observation of its removal (a duplicate removal event, a rescan); only
\* Save, Reload, a reappearance or an external write ends it.
ConsentKeptWhileDeleted ==
  [][ (deleted /\ ~diskPath[docPath] /\ consented /\ deleted')
       => (consented' /\ ~conflict') ]_allVars
====
