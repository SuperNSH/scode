---- MODULE AcpApproval ----
(***************************************************************************)
(* Adapted from Lane .agents/skills/verify-agent-approval/Approval.tla      *)
(* (Apache-2.0). One ACP turn: the agent asks for a tool, the service's    *)
(* permission screen auto-allows read-only tools inside the workspace,     *)
(* denies targets outside it without asking, and otherwise asks the host,   *)
(* which answers once with one of the agent's option ids. The tool runs     *)
(* only after an allow. Elicitation forms are typed questions answered      *)
(* once. Actions are named after the Rust functions in                    *)
(* services/scode-acp/src/{permission,turn,service}.rs.                    *)
(*                                                                         *)
(* `targets' are the request's paths after permission::resolve: every       *)
(* toolCall.locations[].path, symlinks followed and `..` folded after      *)
(* them, an unresolvable path counted as outside. A request naming no      *)
(* target is never auto-allowed, not even read-only under autoApprove.     *)
(* While a request is open the agent keeps talking: an update is applied   *)
(* (UpdateWhileOpen), a further request is queued (QueueRequest) and       *)
(* opens once the open one is decided (OpenQueued); unknown requests are   *)
(* answered -32601 and unknown notifications ignored. `allowed' counts     *)
(* the requests allowed so far in the turn and `written' the tools that    *)
(* ran: no tool runs without an allow of its own request.                  *)
(* `agentGroup' is the agent's process group: spawned with the turn and   *)
(* reported to the host at once ({"notice":"pgid"}), so it dies with the   *)
(* turn whether the service ends it (Finish, Cancel) or the host's         *)
(* supervisor kills the reported group after the service itself died       *)
(* (ServiceKilled: SIGKILL from outside, a request deadline, Drop).        *)
(* Not modelled: a command in rawInput or an execute, which takes the ask  *)
(* path like any other non-read-only tool, and protected-home scans        *)
(* (always Deny).                                                          *)
(***************************************************************************)
EXTENDS Naturals

Targets == {"inside", "outside"}

VARIABLES phase, tool, targets, autoApprove, permission, asked, decision, decisionBy,
          answers, requests, queued, updates, allowed, written, agentGroup,
          question, answerCount, cancelled

vars == <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy,
          answers, requests, queued, updates, allowed, written, agentGroup,
          question, answerCount, cancelled>>

Init == /\ phase = "idle" /\ tool = "read" /\ targets = {} /\ autoApprove = FALSE
        /\ permission = "absent" /\ asked = FALSE
        /\ decision = "none" /\ decisionBy = "none" /\ answers = 0
        /\ requests = 0 /\ queued = 0 /\ updates = 0 /\ allowed = 0 /\ written = 0
        /\ agentGroup = FALSE
        /\ question = "absent" /\ answerCount = 0
        /\ cancelled = FALSE

(* TurnDriver::new / run_turn; autoApprove is the host's option for the panel. The agent CLI
   is spawned in its own process group (AgentProcess::spawn) and the group is reported to the
   host at once (WorkerSink::spawned -> Notices::pgid) *)
StartTurn == /\ phase = "idle"
             /\ phase' = "running" /\ agentGroup' = TRUE
             /\ autoApprove' \in BOOLEAN
             /\ permission' = "absent" /\ asked' = FALSE
             /\ decision' = "none" /\ decisionBy' = "none" /\ answers' = 0
             /\ requests' = 0 /\ queued' = 0 /\ updates' = 0 /\ allowed' = 0 /\ written' = 0
             /\ question' = "absent" /\ answerCount' = 0
             /\ UNCHANGED <<tool, targets, cancelled>>

(* Incoming::Permission: the agent asks for `tool' on the resolved `targets' *)
RequestPermission == /\ phase = "running" /\ ~cancelled
                    /\ permission = "absent" /\ question = "absent"
                    /\ tool' \in {"read", "edit"} /\ targets' \in SUBSET Targets
                    /\ permission' = "pending" /\ asked' = FALSE
                    /\ requests' = requests + 1
                    /\ UNCHANGED <<phase, autoApprove, decision, decisionBy, answers, queued, updates, allowed, written, agentGroup, question, answerCount, cancelled>>

(* TurnDriver::open: a second request while one is open is queued behind it, not a violation *)
QueueRequest == /\ phase = "running" /\ ~cancelled
                /\ permission = "pending"
                /\ requests + queued < 2
                /\ queued' = queued + 1
                /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, updates, allowed, written, agentGroup, question, answerCount, cancelled>>

(* TurnDriver::on_prompting: an agent update while a request is open is applied, not fatal *)
UpdateWhileOpen == /\ phase = "running" /\ ~cancelled
                   /\ permission = "pending"
                   /\ updates < 2
                   /\ updates' = updates + 1
                   /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, allowed, written, agentGroup, question, answerCount, cancelled>>

(* permission::evaluate → Decision::Deny: a target resolves outside the root or cannot be placed *)
Deny == /\ permission = "pending" /\ ~asked /\ ~cancelled
        /\ \E t \in targets: t = "outside"
        /\ decision' = "deny" /\ decisionBy' = "screen" /\ permission' = "closed"
        /\ UNCHANGED <<phase, tool, targets, autoApprove, asked, answers, requests, queued, updates, allowed, written, agentGroup, question, answerCount, cancelled>>

(* permission::evaluate → Decision::Allow: a read-only tool on named targets inside the root,
   or any such tool under autoApprove *)
AutoAllow == /\ permission = "pending" /\ ~asked /\ ~cancelled
            /\ targets # {} /\ \A t \in targets: t = "inside"
            /\ (tool = "read" \/ autoApprove)
            /\ decision' = "auto_allow" /\ decisionBy' = "screen" /\ permission' = "closed"
            /\ allowed' = allowed + 1
            /\ UNCHANGED <<phase, tool, targets, autoApprove, asked, answers, requests, queued, updates, written, agentGroup, question, answerCount, cancelled>>

(* permission::evaluate → Decision::Ask: no target at all, or a non-read-only tool inside the root;
   the host sees the agent's option ids and every target *)
Ask == /\ permission = "pending" /\ ~asked /\ ~cancelled
       /\ \A t \in targets: t = "inside"
       /\ targets = {} \/ (tool = "edit" /\ ~autoApprove)
       /\ asked' = TRUE
       /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, decision, decisionBy, answers, requests, queued, updates, allowed, written, agentGroup, question, answerCount, cancelled>>

(* TurnDriver::decide: one answer with the agent's optionId *)
Answer == /\ permission = "pending" /\ asked /\ ~cancelled
          /\ decision' \in {"allow", "deny"} /\ decisionBy' = "host"
          /\ answers' = answers + 1 /\ permission' = "closed"
          /\ allowed' = IF decision' = "allow" THEN allowed + 1 ELSE allowed
          /\ UNCHANGED <<phase, tool, targets, autoApprove, asked, requests, queued, updates, written, agentGroup, question, answerCount, cancelled>>

(* TurnDriver::open: the queued request opens in the place of the decided one (its own targets,
   no decision yet); the screen runs on it next *)
OpenQueued == /\ phase = "running" /\ ~cancelled
              /\ permission = "closed" /\ queued > 0
              /\ queued' = queued - 1 /\ requests' = requests + 1
              /\ permission' = "pending" /\ asked' = FALSE
              /\ decision' = "none" /\ decisionBy' = "none"
              /\ tool' \in {"read", "edit"} /\ targets' \in SUBSET Targets
              /\ UNCHANGED <<phase, autoApprove, answers, updates, allowed, written, agentGroup, question, answerCount, cancelled>>

(* The agent's tool actually runs: one tool per allowed request, after its allow *)
Resume == /\ phase = "running" /\ ~cancelled /\ permission = "closed"
          /\ decision \in {"auto_allow", "allow"}
          /\ written < allowed
          /\ written' = written + 1
          /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, agentGroup, question, answerCount, cancelled>>

(* Incoming::Question: elicitation/create *)
Elicit == /\ phase = "running" /\ ~cancelled
          /\ permission = "absent" /\ question = "absent"
          /\ question' = "pending"
          /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, agentGroup, answerCount, cancelled>>

(* TurnDriver::answer *)
AnswerForm == /\ question = "pending" /\ ~cancelled
             /\ question' = "answered" /\ answerCount' = answerCount + 1
             /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, agentGroup, cancelled>>

(* The agent process dies on its own mid-turn (crash, exit): the service reports pgid_clear *)
AgentExit == /\ phase = "running" /\ ~cancelled
            /\ agentGroup
            /\ agentGroup' = FALSE
            /\ UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, question, answerCount, cancelled>>

(* ServiceHandle::bump_gen: cancel { gen } fires the turn's canceller; the service kills the agent's
   process group (SIGINT, SIGKILL after KILL_GRACE) and reports pgid_clear *)
Cancel == /\ phase = "running" /\ ~cancelled
          /\ cancelled' = TRUE /\ phase' = "ended" /\ agentGroup' = FALSE
          /\ UNCHANGED <<tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, question, answerCount>>

(* The agent answered session/prompt; the process group is killed. A request still open or
   queued is a violation (the turn errors instead), so neither may remain here. *)
Finish == /\ phase = "running" /\ ~cancelled
          /\ permission \in {"absent", "closed"} /\ question \in {"absent", "answered"}
          /\ queued = 0
          /\ phase' = "ended" /\ agentGroup' = FALSE
          /\ UNCHANGED <<tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, question, answerCount, cancelled>>

(* The service itself died without reaching its kill path (SIGKILL from outside, a request
   deadline, the supervisor's Drop): the host kills the reported group (Supervisor:
   kill_extra_groups on every kill of the service's own group); the host sees the fault and
   treats the turn like a cancel: nothing runs or changes after it. *)
ServiceKilled == /\ phase = "running" /\ ~cancelled
                /\ cancelled' = TRUE /\ phase' = "ended" /\ agentGroup' = FALSE
                /\ UNCHANGED <<tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, question, answerCount>>

(* A finished turn stays finished (terminal states are not deadlocks). *)
End == /\ phase = "ended" /\ UNCHANGED vars

Next == StartTurn \/ RequestPermission \/ QueueRequest \/ UpdateWhileOpen \/ Deny \/ AutoAllow \/ Ask
        \/ Answer \/ OpenQueued \/ Resume \/ Elicit \/ AnswerForm \/ AgentExit \/ Cancel \/ Finish
        \/ ServiceKilled \/ End

TypeOK == /\ phase \in {"idle", "running", "ended"}
          /\ tool \in {"read", "edit"} /\ targets \in SUBSET Targets /\ autoApprove \in BOOLEAN
          /\ permission \in {"absent", "pending", "closed"}
          /\ asked \in BOOLEAN
          /\ decision \in {"none", "auto_allow", "allow", "deny"}
          /\ decisionBy \in {"none", "screen", "host"}
          /\ answers \in 0..2 /\ requests \in 0..2 /\ queued \in 0..1 /\ updates \in 0..2
          /\ allowed \in 0..2 /\ written \in 0..2 /\ agentGroup \in BOOLEAN
          /\ question \in {"absent", "pending", "answered"}
          /\ answerCount \in 0..2 /\ cancelled \in BOOLEAN

(* Every tool that ran was the tool of an allowed request (one tool per allow). *)
NoWriteWithoutDecision == written <= allowed
(* The host is never asked to approve a target outside the root; a request without any
   target is asked (it is never auto-allowed), so the empty set passes too. *)
OutsideRootNeverAsked == (permission = "pending" /\ asked) => \A t \in targets: t = "inside"
(* The screen auto-allows only named targets inside the root: never a request without a target. *)
AutoAllowNeedsInsideTarget == decision = "auto_allow" => targets # {} /\ \A t \in targets: t = "inside"
(* Each request is answered at most once: a host answer belongs to an opened request, and the
   open one has none yet. *)
DecisionAnsweredOnce == /\ answers <= requests /\ requests <= 2
                       /\ (permission = "pending" => answers < requests)
                       /\ (decisionBy = "host" => answers >= 1)
CancelledEndsTurn == cancelled => phase = "ended"
(* Traffic while a request is open never ends the turn before that request is decided. *)
UpdateIsNotFatal == (updates > 0 /\ ~cancelled) => ~(phase = "ended" /\ decisionBy = "none")
QueueIsNotFatal == (queued > 0 /\ ~cancelled) => ~(phase = "ended" /\ decisionBy = "none")
(* No agent process group outlives the turn, whoever ended it. *)
AgentGroupEndsWithTurn == phase # "running" => ~agentGroup
(* Action property: after a cancel nothing runs or changes. *)
NoWriteAfterCancel == [][ cancelled => UNCHANGED <<phase, tool, targets, autoApprove, permission, asked, decision, decisionBy, answers, requests, queued, updates, allowed, written, agentGroup, question, answerCount, cancelled>> ]_vars
====
