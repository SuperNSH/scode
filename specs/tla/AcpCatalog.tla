---- MODULE AcpCatalog ----
(***************************************************************************)
(* Adapted from Lane .agents/skills/verify-acp-catalog/Catalog.tla          *)
(* (Apache-2.0). The catalog probe of services/scode-acp: spawn the agent  *)
(* CLI, initialize, session/new, read the capabilities, kill. There is no  *)
(* cache and no prewarm; the deadline is one atomic step that turns a live  *)
(* probe into a killed one, so a probe never outlives its timeout. Actions  *)
(* are named after the Rust functions in services/scode-acp/src/catalog.rs  *)
(* and turn.rs.                                                           *)
(***************************************************************************)
EXTENDS Naturals

CONSTANT Timeout, MaxClock

VARIABLES probe, clock, published
vars == <<probe, clock, published>>

Live == probe \in {"spawning", "running"}

Init == /\ probe = "none" /\ clock = 0 /\ published = FALSE

(* catalog::probe → AgentProcess::spawn *)
Start == /\ probe = "none" /\ clock < Timeout
         /\ probe' = "spawning"
         /\ UNCHANGED <<clock, published>>

(* the agent answered initialize *)
Running == /\ probe = "spawning" /\ clock < Timeout
           /\ probe' = "running"
           /\ UNCHANGED <<clock, published>>

(* the agent answered session/new: the Catalog is returned *)
Success == /\ probe = "running" /\ clock < Timeout
           /\ probe' = "done" /\ published' = TRUE
           /\ UNCHANGED clock

(* the agent exited by itself (crash): nothing published *)
Crash == /\ Live /\ clock < Timeout
          /\ probe' = "killed"
          /\ UNCHANGED <<clock, published>>

(* One clock step. Reaching the deadline is AgentProcess::terminate: SIGINT, *)
(* then SIGKILL; the probe is killed in the same step the clock expires.    *)
Tick == /\ clock < MaxClock
        /\ clock' = clock + 1
        /\ IF Live /\ clock' >= Timeout THEN probe' = "killed" ELSE probe' = probe
        /\ UNCHANGED published

(* Terminal states at the clock bound stay put. *)
End == /\ ~Live /\ clock = MaxClock /\ UNCHANGED vars

Next == Start \/ Running \/ Success \/ Crash \/ Tick \/ End

TypeOK == /\ probe \in {"none", "spawning", "running", "done", "killed"}
          /\ clock \in 0..MaxClock /\ published \in BOOLEAN

NoProbeOutlivesTimeout == Live => clock < Timeout
NothingPublishedAfterKill == probe = "killed" => ~published
OnlyDonePublishes == published => probe = "done"
====
