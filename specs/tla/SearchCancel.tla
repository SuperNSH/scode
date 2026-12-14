---- MODULE SearchCancel ----
EXTENDS Naturals, TLC, Sequences, FiniteSets

\* Search workers, cancellation and stale results (PRD 120 §3-§4).
\* Actions are named after the Rust functions they model:
\*   Start     -> scode_search::text::search_text entry (new query epoch)
\*   Enqueue   -> walker hands a file to the bounded pending queue
\*   Work      -> a worker picks a pending file up
\*   Emit      -> MatchSink::on_match delivery to the caller
\*   Cancel    -> scode_search::cancel::CancelToken::cancel (bumps generation)
\*   DropStale -> sink/walker generation check drops a stale result
\*   Finish    -> worker finishes a file with no emission
\*   Ack       -> dispatcher acknowledges cancellation (workers joined)

CONSTANTS MaxQueue, Workers, MaxGen

VARIABLES gen, cancelled, acked, queue, inflight, emittedCur

vars == <<gen, cancelled, acked, queue, inflight, emittedCur>>

TypeOK ==
  /\ gen \in 0..MaxGen
  /\ cancelled \in BOOLEAN
  /\ acked \in BOOLEAN
  /\ queue \in Seq(0..MaxGen)
  /\ inflight \subseteq 0..MaxGen
  /\ emittedCur \subseteq 0..MaxGen

Init ==
  /\ gen = 1
  /\ cancelled = FALSE
  /\ acked = FALSE
  /\ queue = <<>>
  /\ inflight = {}
  /\ emittedCur = {}

\* A new query epoch re-arms the token after a previous cancellation
\* has been acknowledged and all workers have drained. The generation
\* itself only moves at Cancel (and at Init), mirroring CancelToken.
Start ==
  /\ acked
  /\ inflight = {}
  /\ queue = <<>>
  /\ cancelled' = FALSE
  /\ acked' = FALSE
  /\ UNCHANGED <<gen, queue, inflight, emittedCur>>

Enqueue ==
  /\ ~cancelled
  /\ Len(queue) < MaxQueue
  /\ queue' = Append(queue, gen)
  /\ UNCHANGED <<gen, cancelled, acked, inflight, emittedCur>>

Work ==
  /\ Len(queue) > 0
  /\ Cardinality(inflight) < Workers
  /\ inflight' = inflight \cup {Head(queue)}
  /\ queue' = Tail(queue)
  /\ UNCHANGED <<gen, cancelled, acked, emittedCur>>

\* Emission is allowed only for the current generation and only
\* before cancellation. This is the sink-side generation check in
\* search_text / search_structural.
Emit ==
  /\ ~cancelled
  /\ gen \in inflight
  /\ inflight' = inflight \ {gen}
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
  /\ \E g \in inflight: (g # gen /\ inflight' = inflight \ {g})
  /\ UNCHANGED <<gen, cancelled, acked, queue, emittedCur>>

Finish ==
  /\ \E g \in inflight: inflight' = inflight \ {g}
  /\ UNCHANGED <<gen, cancelled, acked, queue, emittedCur>>

\* Acknowledgement happens only once the queue is drained and no
\* worker still holds a result: in Rust the dispatcher joins the
\* workers before search_text returns after a cancel.
Ack ==
  /\ cancelled
  /\ ~acked
  /\ queue = <<>>
  /\ inflight = {}
  /\ acked' = TRUE
  /\ UNCHANGED <<gen, cancelled, queue, inflight, emittedCur>>

Stutter == UNCHANGED vars

Next ==
  \/ Start \/ Enqueue \/ Work \/ Emit \/ Cancel \/ DropStale
  \/ Finish \/ Ack \/ Stutter

Spec == Init /\ [][Next]_vars

\* ---- Safety invariants ----

\* Every emission recorded in the current epoch is for the current
\* generation. Cancel clears the epoch and bumps the generation, so
\* a stale emission after Cancel violates this.
NoEmitAfterCancel == emittedCur \subseteq {gen}

QueueBounded == Len(queue) <= MaxQueue

InflightBounded == Cardinality(inflight) <= Workers

NoWorkerAfterCancelAck ==
  (cancelled /\ acked) => (inflight = {} /\ queue = <<>>)

====