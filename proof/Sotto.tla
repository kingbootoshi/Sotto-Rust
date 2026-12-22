---------------------------- MODULE Sotto ----------------------------
EXTENDS Naturals, FiniteSets
CONSTANT Reassert
VARIABLES phase, capture, engine, overlay, clip, sent, bad
vars == <<phase, capture, engine, overlay, clip, sent, bad>>
T == {1,2}
Init == /\ phase = [t \in T |-> "new"]
        /\ capture = 0 /\ engine = 0 /\ overlay = 0 /\ clip = 0
        /\ sent = {} /\ bad = FALSE
Set(t,p) == phase' = [phase EXCEPT ![t] = p]
Hide(t) == overlay' = IF overlay = t THEN 0 ELSE overlay
Start(t) == /\ phase[t] = "new" /\ capture = 0
            /\ Set(t,"permission") /\ capture' = t
            /\ UNCHANGED <<engine,overlay,clip,sent,bad>>
Grant(t) == /\ phase[t] \in {"permission","released"}
            /\ Set(t, IF phase[t] = "released" THEN "closing" ELSE "recording")
            /\ overlay' = t
            /\ UNCHANGED <<capture,engine,clip,sent,bad>>
Release(t) == /\ phase[t] = "permission" /\ Set(t,"released")
              /\ UNCHANGED <<capture,engine,overlay,clip,sent,bad>>
Deny(t) == /\ phase[t] \in {"permission","released"} /\ Set(t,"done")
           /\ capture' = 0 /\ UNCHANGED <<engine,overlay,clip,sent,bad>>
Finish(t) == /\ phase[t] \in {"recording","closing"}
             /\ capture' = 0
             /\ \E reason \in {"stop","escape","route","short","startFailed"},
                    bytes \in {"empty","unknown","audio"}:
                 LET deliver == reason \in {"stop","route"}
                     discard == reason \in {"short","startFailed"} /\ bytes = "empty"
                 IN /\ Set(t, IF deliver THEN "queued" ELSE IF discard THEN "done" ELSE "save")
                    /\ overlay' = IF deliver THEN overlay ELSE 0
                    /\ bad' = (bad \/ (discard /\ bytes # "empty") \/ capture # t)
             /\ UNCHANGED <<engine,clip,sent>>
RecoverOrRetry(t) == /\ phase[t] = "new" /\ Set(t,"save")
                     /\ UNCHANGED <<capture,engine,overlay,clip,sent,bad>>
Run(t) == /\ phase[t] \in {"queued","save"} /\ engine = 0
          /\ engine' = t /\ Set(t,IF phase[t] = "queued" THEN "live" ELSE "history")
          /\ UNCHANGED <<capture,overlay,clip,sent,bad>>
Result(t) == /\ engine = t /\ engine' = 0 /\ Hide(t)
             /\ \E outcome \in {"error","empty","copy","instant","impact"}:
                  LET copy == phase[t] = "live" /\ outcome \notin {"error","empty"}
                  IN /\ clip' = IF copy THEN t ELSE clip
                     /\ Set(t, IF copy /\ outcome = "instant" THEN "instant" ELSE
                                 IF copy /\ outcome = "impact" THEN "flying" ELSE "done")
             /\ UNCHANGED <<capture,sent,bad>>
Arrive(t) == /\ phase[t] \in {"instant","posted","flying"}
             /\ Set(t, IF phase[t] = "posted" THEN "done" ELSE "waiting")
             /\ clip' = IF phase[t] = "flying" THEN t ELSE clip
             /\ UNCHANGED <<capture,engine,overlay,sent,bad>>
Dispatch(t) == /\ phase[t] \in {"instant","waiting"}
               /\ clip' = IF Reassert THEN t ELSE clip
               /\ bad' = (bad \/ clip' # t \/ t \in sent)
               /\ sent' = sent \cup {t}
               /\ Set(t, IF phase[t] = "instant" THEN "posted" ELSE "done")
               /\ UNCHANGED <<capture,engine,overlay>>
Progress(t) == Grant(t) \/ Deny(t) \/ Finish(t) \/ Run(t) \/ Result(t) \/ Arrive(t) \/ Dispatch(t)
ManualCopy == /\ clip' \in T /\ UNCHANGED <<phase,capture,engine,overlay,sent,bad>>
Next == ManualCopy \/ (\E t \in T : Start(t) \/ Release(t) \/ RecoverOrRetry(t) \/ Progress(t))
\* Duplicate input edges and stale callbacks leave state unchanged. Fair progress includes eventual user stop.
Spec == Init /\ [][Next]_vars /\ (\A t \in T : WF_vars(Progress(t)))
Safe == /\ ~bad /\ sent \subseteq T
        /\ \A t \in T :
           /\ (capture = t) <=> (phase[t] \in {"permission","released","recording","closing"})
           /\ (engine = t) <=> (phase[t] \in {"live","history"})
           /\ phase[t] \in {"recording","closing"} => overlay = t
           /\ t \in sent => phase[t] \in {"posted","done"}
Released == \A t \in T : (phase[t] # "new") ~> (phase[t] = "done")
====================================================================
