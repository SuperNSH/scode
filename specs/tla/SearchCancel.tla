---- MODULE SearchCancel ----
EXTENDS Naturals, TLC, Sequences, FiniteSets

\* Search workers, cancellation and stale results (PRD 120 \u00a73-\u00a74).
\* Actions are named after the Rust functions they model:
\*   Enqueue   -> walker hands a file to the bounded pending queue
\*   Work      -> a worker picks a pending file up
\*   Emit      -> MatchSink::on_match delivery to the caller
\*   Cancel    -> scode_search::cancel::CancelToken::cancel (bumps generation)
\*   DropStale -> sink/walker generation check drops a stale result
\*   Finish    -> worker finishes a file with no emission
\*   Ack       -> dispatcher acknowledges cancellation (workers joined)
\*
\* The token is single-use (W9 L3): there is no re-arm action.
\* CancelToken starts at generation 0, the first cancel bumps it
\* to 1, and a cancelled token never becomes current again; the
\* model starts at the live generation 1. There is no Start.
\*
\* inflight is a sequence used as a multiset (bag) of generations:
\* duplicate generations from distinct workers stay distinct, so
\* the InflightBounded guard in Work is load-bearing (mutation-
\* checked: dropping it lets Len(inflight) exceed Workers).

CONSTANTS MaxQueue, Workers, MaxGen

VARIABLES gen, cancelled, acked, queue, inflight, emittedCur

vars == <<gen, cancelled, acked, queue, inflight, emittedCur>>

TypeOK ==
  /\ gen \in 0..MaxGen
  /\ cancelled \in BOOLEAN
  /\ acked \in BOOLEAN
  /\ queue \in Seq(0..MaxGen)
  /\ inflight \in Seq(0..MaxGen)
  /\ emittedCur \subseteq 0..MaxGen

Init ==
  /\ gen = 1
  /\ cancelled = FALSE
  /\ acked = FALSE
  /\ queue = <<>>
  /\ inflight = <<>>
  /\ emittedCur = {}

Enqueue ==
  /\ ~cancelled
  /\ Len(queue) < MaxQueue
  /\ queue' = Append(queue, gen)
  /\ UNCHANGED <<gen, cancelled, acked, inflight, emittedCur>>

Work ==
  /\ Len(queue) > 0
  /\ Len(inflight) < Workers
  /\ inflight' = Append(inflight, Head(queue))
  /\ queue' = Tail(queue)
  /\ UNCHANGED <<gen, cancelled, acked, emittedCur>>

RECURSIVE RemoveAtSeq(_, _)
RemoveAtSeq(s, i) ==
  IF Len(s) = 0 THEN <<>>
  ELSE IF i = 1 THEN Tail(s)
  ELSE <<Head(s)>> \o RemoveAtSeq(Tail(s), i - 1)

\* Emission is allowed only for the current generation and only
\* before cancellation. This is the sink-side generation check in
\* search_text / search_structural.
Emit ==
  /\ ~cancelled
  /\ \E i \in DOMAIN inflight: inflight[i] = gen /\ inflight' = RemoveAtSeq(inflight, i)
  /\ emittedCur' = emittedCur \cup {gen}
  /\ UNCHANGED <<gen, cancelled, acked, queue>>

Cancel ==
  /\ ~cancelled
  /\ gen < MaxGen
  /\ cancelled' = TRUE
  /\ gen' = gen + 1
  /\ emittedCur' = {}
  /\ UNCHANGED <<acked, queue, inflight>>

DropStale ==
  /\ \E i \in DOMAIN inflight: (inflight[i] # gen /\ inflight' = RemoveAtSeq(inflight, i))
  /\ UNCHANGED <<gen, cancelled, acked, queue, emittedCur>>

Finish ==
  /\ \E i \in DOMAIN inflight: inflight' = RemoveAtSeq(inflight, i)
  /\ UNCHANGED <<gen, cancelled, acked, queue, emittedCur>>

\* Acknowledgement happens only once the queue is drained and no
\* worker still holds a result: in Rust the dispatcher joins the
\* workers before search_text returns after a cancel.
Ack ==
  /\ cancelled
  /\ ~acked
  /\ queue = <<>>
  /\ inflight = <<>>
  /\ acked' = TRUE
  /\ UNCHANGED <<gen, cancelled, queue, inflight, emittedCur>>

Stutter == UNCHANGED vars

Next ==
  \/ Enqueue \/ Work \/ Emit \/ Cancel \/ DropStale
  \/ Finish \/ Ack \/ Stutter

Spec == Init /\ [][Next]_vars

\* ---- Safety invariants ----

\* Every emission recorded in the current epoch is for the current
\* generation. Cancel clears the epoch and bumps the generation, so
\* a stale emission after Cancel violates this.
NoEmitAfterCancel == emittedCur \subseteq {gen}

QueueBounded == Len(queue) <= MaxQueue

InflightBounded == Len(inflight) <= Workers

NoWorkerAfterCancelAck ==
  (cancelled /\ acked) => (inflight = <<>> /\ queue = <<>>)
====
