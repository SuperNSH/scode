#!/usr/bin/env bash
# Mutation checks in specs/tla/MUTATION.md terms for the amendment: each
# mutation must make TLC fail on the named invariant; the copy is restored.
# W75: the eighth mutation is the R-06 equal-bytes conflict settle.
# W77: the ninth mutation is the R-08 consent revoked by a re-observed removal.
set -uo pipefail
here=$(cd "$(dirname "$0")" && pwd)
export TMPDIR=${TMPDIR:-$HOME/cache/tmp}
JAR=${TLA2TOOLS_JAR:-/home/thragg/nsh/scode/specs/tla/tla2tools.jar}
log="$here/../logs/tlc-mutation.txt"
: > "$log"
cd "$here"
mutate() { # name, python-expr-old, python-expr-new, expected-invariant
  cp SaveWatchMoves.tla "$TMPDIR/SaveWatchMoves.orig.tla"
  python3 - "$2" "$3" <<'PY'
import sys
p='SaveWatchMoves.tla'; s=open(p).read()
old,new=sys.argv[1],sys.argv[2]
assert s.count(old)==1, (old, s.count(old))
open(p,'w').write(s.replace(old,new))
PY
  echo "== mutation: $1 (expect $4 violated)" >> "$log"
  java -Djava.io.tmpdir="$TMPDIR" -cp "$JAR" tlc2.TLC -cleanup -config SaveWatchMoves.cfg SaveWatchMoves.tla >> "$log" 2>&1
  echo "[$(date +%T)] exit $?" >> "$log"
  cp "$TMPDIR/SaveWatchMoves.orig.tla" SaveWatchMoves.tla
}
mutate "unexplained removal leaves deleted flag clear" "  /\ deleted' = TRUE
  /\ (dirty /\ ~deleted) => (conflict' = TRUE /\ consented' = FALSE)
  /\ (~dirty \/ deleted) => UNCHANGED <<conflict, consented>>
  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE" "  /\ deleted' = FALSE
  /\ (dirty /\ ~deleted) => (conflict' = TRUE /\ consented' = FALSE)
  /\ (~dirty \/ deleted) => UNCHANGED <<conflict, consented>>
  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE" NoSilentStay
mutate "unexplained removal follows the first candidate (automatic pairing)" "  /\ UNCHANGED <<docPath, bufRev, savedRev, diskRev, baseRev, lastOverwrote,
                 lastConsented, moved, dismissed, content>>

\* The UI reconciles" "  /\ docPath' = IF offered' = {} THEN docPath ELSE \"p1\"
  /\ UNCHANGED <<bufRev, savedRev, diskRev, baseRev, lastOverwrote,
                 lastConsented, moved, dismissed, content>>

\* The UI reconciles" PathFollowsOnlyExplicitly
mutate "unexplained removal emits no rescan" "  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE
  /\ IF deleted" "  /\ backupHeld' = FALSE
  /\ rescanEmitted' = FALSE
  /\ IF deleted" EveryUnexplainedRemovalRescans
mutate "follow accepts a backup-shaped destination" "  /\ (to \in offered \/ (to \in Root /\ to \notin BackupShaped))" "  /\ (to \in offered \/ to \in Root \/ to \in BackupShaped)" NeverFollowsBackup
mutate "scan lists backup-shaped destinations (no Root bound)" "Candidates == {q \in PATHS : q # docPath /\ diskPath[q] /\ q \in Root" "Candidates == {q \in PATHS : q # docPath /\ diskPath[q] /\ q \in PATHS" CandidatesAreStructural
mutate "duplicate removal of an already-deleted document re-offers" "  /\ IF deleted
     THEN UNCHANGED <<offered, removals, firstOffers, reOffers>>" "  /\ IF deleted
     THEN /\ firstOffers' = firstOffers + 1
          /\ UNCHANGED <<offered, removals, reOffers>>" OneFirstOfferPerRemoval
mutate "Save records lastConsented = FALSE even when the user consented" "     /\ lastConsented' = consented
     /\ savedRev' = bufRev" "     /\ lastConsented' = FALSE
     /\ savedRev' = bufRev" NoUnconsentedOverwrite
mutate "equal destination bytes leave a deleted document's conflict unchanged (W75 R-06)" "          /\ IF deleted THEN conflict' = (diskRev # baseRev) ELSE UNCHANGED conflict" "          /\ UNCHANGED conflict" NoStaleConflictAfterPureMoveFollow
mutate "re-observing the removal of a deleted dirty document revokes the consent (W77 R-08)" "  /\ (dirty /\ ~deleted) => (conflict' = TRUE /\ consented' = FALSE)
  /\ (~dirty \/ deleted) => UNCHANGED <<conflict, consented>>
  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE" "  /\ dirty => (conflict' = TRUE /\ consented' = FALSE)
  /\ ~dirty => UNCHANGED <<conflict, consented>>
  /\ backupHeld' = FALSE
  /\ rescanEmitted' = TRUE" ConsentKeptWhileDeleted
echo done > "$here/../logs/tlc-mutation-done.txt"
