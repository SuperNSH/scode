---- MODULE AcpApproval ----
(***************************************************************************)
(* Adapted from Lane .agents/skills/verify-agent-approval/Approval.tla      *)
(* (Apache-2.0). One ACP turn: the agent asks for a tool, the service's    *)
(* permission screen auto-allows read-only tools inside the workspace,      *)
(* denies targets outside it without asking, and otherwise asks the host,   *)
(* which answers once with one of the agent's option ids. The tool runs     *)
(* only after an allow. Elicitation forms are typed questions answered      *)
(* once. Actions are named after the Rust functions in                    *)
(* services/scode-acp/src/{permission,turn}.rs.                            *)
(***************************************************************************)
EXTENDS Naturals

VARIABLES phase, tool, target, permission, asked, decision, decisionBy, answers,
          question, answerCount, written, cancelled

vars == <<phase, tool, target, permission, asked, decision, decisionBy, answers,
          question, answerCount, written, cancelled>>

Init == /\ phase = "idle" /\ tool = "read" /\ target = "inside"
        /\ permission = "absent" /\ asked = FALSE
        /\ decision = "none" /\ decisionBy = "none" /\ answers = 0
        /\ question = "absent" /\ answerCount = 0
        /\ written = FALSE /\ cancelled = FALSE

(* TurnDriver::new / run_turn *)
StartTurn == /\ phase = "idle"
             /\ phase' = "running" /\ written' = FALSE
             /\ decision' = "none" /\ decisionBy' = "none" /\ answers' = 0
             /\ UNCHANGED <<tool, target, permission, asked, question, answerCount, cancelled>>

(* Incoming::Permission: the agent asks for `tool' on `target' *)
RequestPermission == /\ phase = "running" /\ ~cancelled
                    /\ permission = "absent" /\ question = "absent"
                    /\ tool' \in {"read", "edit"} /\ target' \in {"inside", "outside"}
                    /\ permission' = "pending" /\ asked' = FALSE
                    /\ UNCHANGED <<phase, question, decision, decisionBy, answers, answerCount, written, cancelled>>

(* permission::evaluate → Decision::Deny: outside the root or a protected scan *)
Deny == /\ permission = "pending" /\ ~asked /\ ~cancelled
        /\ target = "outside"
        /\ decision' = "deny" /\ decisionBy' = "screen" /\ permission' = "closed"
        /\ UNCHANGED <<phase, tool, target, asked, answers, question, answerCount, written, cancelled>>

(* permission::evaluate → Decision::Allow: read-only inside the root *)
AutoAllow == /\ permission = "pending" /\ ~asked /\ ~cancelled
            /\ target = "inside" /\ tool = "read"
            /\ decision' = "auto_allow" /\ decisionBy' = "screen" /\ permission' = "closed"
            /\ UNCHANGED <<phase, tool, target, asked, answers, question, answerCount, written, cancelled>>

(* permission::evaluate → Decision::Ask: the host sees the agent's option ids *)
Ask == /\ permission = "pending" /\ ~asked /\ ~cancelled
       /\ target = "inside" /\ tool = "edit"
       /\ asked' = TRUE
       /\ UNCHANGED <<phase, tool, target, permission, decision, decisionBy, answers, question, answerCount, written, cancelled>>

(* TurnDriver::decide: one answer with the agent's optionId *)
Answer == /\ permission = "pending" /\ asked /\ ~cancelled
          /\ decision' \in {"allow", "deny"} /\ decisionBy' = "host"
          /\ answers' = answers + 1 /\ permission' = "closed"
          /\ UNCHANGED <<phase, tool, target, asked, question, answerCount, written, cancelled>>

(* The agent's tool actually runs *)
Resume == /\ phase = "running" /\ ~cancelled /\ permission = "closed"
          /\ decision \in {"auto_allow", "allow"}
          /\ written' = TRUE
          /\ UNCHANGED <<phase, tool, target, permission, asked, decision, decisionBy, answers, question, answerCount, cancelled>>

(* Incoming::Question: elicitation/create *)
Elicit == /\ phase = "running" /\ ~cancelled
          /\ permission = "absent" /\ question = "absent"
          /\ question' = "pending"
          /\ UNCHANGED <<phase, tool, target, permission, asked, decision, decisionBy, answers, answerCount, written, cancelled>>

(* TurnDriver::answer *)
AnswerForm == /\ question = "pending" /\ ~cancelled
             /\ question' = "answered" /\ answerCount' = answerCount + 1
             /\ UNCHANGED <<phase, tool, target, permission, asked, decision, decisionBy, answers, written, cancelled>>

(* cancel op / EOF *)
Cancel == /\ phase = "running" /\ ~cancelled
          /\ cancelled' = TRUE /\ phase' = "ended"
          /\ UNCHANGED <<tool, target, permission, asked, decision, decisionBy, answers, question, answerCount, written>>

(* The agent answered session/prompt; the process group is killed *)
Finish == /\ phase = "running" /\ ~cancelled
          /\ permission \in {"absent", "closed"} /\ question \in {"absent", "answered"}
          /\ phase' = "ended"
          /\ UNCHANGED <<tool, target, permission, asked, decision, decisionBy, answers, question, answerCount, written, cancelled>>

(* A finished turn stays finished (terminal states are not deadlocks). *)
End == /\ phase = "ended" /\ UNCHANGED vars

Next == StartTurn \/ RequestPermission \/ Deny \/ AutoAllow \/ Ask \/ Answer \/ Resume
        \/ Elicit \/ AnswerForm \/ Cancel \/ Finish \/ End

TypeOK == /\ phase \in {"idle", "running", "ended"}
          /\ tool \in {"read", "edit"} /\ target \in {"inside", "outside"}
          /\ permission \in {"absent", "pending", "closed"}
          /\ asked \in BOOLEAN
          /\ decision \in {"none", "auto_allow", "allow", "deny"}
          /\ decisionBy \in {"none", "screen", "host"}
          /\ answers \in 0..2 /\ question \in {"absent", "pending", "answered"}
          /\ answerCount \in 0..2 /\ written \in BOOLEAN /\ cancelled \in BOOLEAN

NoWriteWithoutDecision == written => /\ decision \in {"auto_allow", "allow"}
                                /\ permission = "closed"
OutsideRootNeverAsked == (permission = "pending" /\ asked) => target = "inside"
DecisionAnsweredOnce == /\ answers <= 1
                       /\ (decisionBy = "host" => answers = 1)
                       /\ (asked => answers <= 1)
CancelledEndsTurn == cancelled => phase = "ended"
(* Action property: after a cancel nothing runs or changes. *)
NoWriteAfterCancel == [][ cancelled => UNCHANGED <<phase, tool, target, permission, asked, decision, decisionBy, answers, question, answerCount, written, cancelled>> ]_vars
====
cat > AcpApproval.cfg <<'EOF'
INIT Init
NEXT Next
INVARIANT TypeOK
INVARIANT NoWriteWithoutDecision
INVARIANT OutsideRootNeverAsked
INVARIANT DecisionAnsweredOnce
INVARIANT NoWriteAfterCancel
