---------------------------- MODULE Sotto ----------------------------
EXTENDS Naturals
CONSTANTS Reassert, GuardDispatch, GuardHide, GuardRetry

\* Two chronological takes, one process restart, one manual retry per failed
\* attempt. A restart loses in-memory work, not the WAV or a posted paste.
T == {1,2}
Capturing == {"permission","released","recording","closing"}
Queued == {"queued","save","retry"}
Running == {"live","history","retrying"}
Pasting == {"instant","waiting"}
Terminal == {"done","failed","kept"}
VARIABLES phase, pressed, capture, engine, restarted, overlay, hides, head, clip, sent, bad
vars == <<phase,pressed,capture,engine,restarted,overlay,hides,head,clip,sent,bad>>

Init == /\ phase = [t \in T |-> "new"]
        /\ pressed = FALSE /\ capture = 0 /\ engine = 0 /\ restarted = FALSE
        /\ overlay = 0 /\ hides = {}
        /\ head = 0 /\ clip = 0 /\ sent = {} /\ bad = "ok"

Set(t,p) == phase' = [phase EXCEPT ![t] = p]
Job(t) == t + (IF phase[t] \in {"retry","retrying"} THEN 2 ELSE 0)
            + (IF restarted THEN 4 ELSE 0)
\* Generations 1,2 are listening panels. 3,4 are their error replacements.
ErrorPanel(t) == /\ overlay' = t + 2 /\ hides' = hides \cup {t + 2}
Hide(g) ==
    /\ g \in hides
    /\ hides' = hides \ {g}
    /\ overlay' = IF GuardHide /\ overlay # g THEN overlay ELSE 0
    /\ bad' = IF overlay # g /\ overlay' # overlay THEN "hide" ELSE bad
    /\ UNCHANGED <<phase,pressed,capture,engine,restarted,head,clip,sent>>

Start(t) ==
    /\ phase[t] = "new" /\ (t = 1 \/ phase[1] # "new")
    /\ Set(t,"permission") /\ capture' = t /\ pressed' = TRUE
    /\ UNCHANGED <<engine,restarted,overlay,hides,head,clip,sent,bad>>

Permission(t) ==
    IF capture # t \/ phase[t] \notin {"permission","released"} THEN UNCHANGED vars
    ELSE /\ \/ /\ Set(t, IF phase[t] = "released" THEN "closing" ELSE "recording")
               /\ overlay' = t /\ UNCHANGED <<capture,hides>>
            \/ /\ Set(t,"done") /\ capture' = 0 /\ ErrorPanel(t)
         /\ UNCHANGED <<pressed,engine,restarted,head,clip,sent,bad>>

Finish(t,reason,down) ==
    /\ capture' = 0 /\ pressed' = down
    /\ \E bytes \in {"empty","unknown","audio"}:
        LET live == reason = "stop"
            discard == reason \notin {"stop","escape"} /\ bytes = "empty"
        IN /\ Set(t, IF live THEN "queued" ELSE IF discard THEN "done" ELSE "save")
           /\ IF reason = "startFailed" THEN ErrorPanel(t)
              ELSE /\ UNCHANGED overlay
                   /\ hides' = IF live THEN hides ELSE hides \cup {t}
           /\ bad' = IF capture # t THEN "capture"
                     ELSE IF discard /\ bytes # "empty" THEN "discard"
                     ELSE IF live /\ reason # "stop" THEN "delivery" ELSE bad
    /\ UNCHANGED <<engine,restarted,head,clip,sent>>

Stop(t,down) == \E reason \in {"stop","short"} : Finish(t,reason,down)
Edge(down,held) ==
    IF down = pressed THEN UNCHANGED vars
    ELSE IF capture = 0 THEN
        IF down THEN \E t \in T : Start(t)
        ELSE /\ pressed' = FALSE
             /\ UNCHANGED <<phase,capture,engine,restarted,overlay,hides,head,clip,sent,bad>>
    ELSE IF phase[capture] \in {"released","closing"} THEN UNCHANGED vars
    ELSE IF phase[capture] = "recording" /\ (down \/ held) THEN Stop(capture,down)
    ELSE /\ pressed' = down
         /\ IF ~down /\ held THEN Set(capture,"released") ELSE UNCHANGED phase
         /\ UNCHANGED <<capture,engine,restarted,overlay,hides,head,clip,sent,bad>>

Interrupt(t) ==
    IF capture = t /\ phase[t] = "recording" THEN Finish(t,"route",pressed)
    ELSE UNCHANGED vars

AfterCrash(p) ==
    IF p \in {"recording","closing"} \cup Queued \cup Running THEN "orphan"
    ELSE IF p \in {"new","orphan"} \cup Terminal THEN p ELSE "done"
Restart ==
    /\ ~restarted /\ restarted' = TRUE
    /\ phase' = [t \in T |-> AfterCrash(phase[t])]
    /\ pressed' = FALSE /\ capture' = 0 /\ engine' = 0
    /\ overlay' = 0 /\ hides' = {} /\ head' = 0
    /\ UNCHANGED <<clip,sent,bad>>

Recover(t) == /\ phase[t] = "orphan" /\ Set(t,"save")
              /\ UNCHANGED <<pressed,capture,engine,restarted,overlay,hides,head,clip,sent,bad>>
Retry(t) == /\ phase[t] = "failed" /\ Set(t,"retry")
            /\ UNCHANGED <<pressed,capture,engine,restarted,overlay,hides,head,clip,sent,bad>>
Run(t) ==
    /\ phase[t] \in Queued /\ engine = 0 /\ engine' = Job(t)
    /\ Set(t, CASE phase[t] = "queued" -> "live"
                [] phase[t] = "retry" -> "retrying"
                [] OTHER -> "history")
    /\ UNCHANGED <<pressed,capture,restarted,overlay,hides,head,clip,sent,bad>>

\* A failed save or recognition retains a retryable WAV. History jobs never
\* receive delivery rights, even if their file originated as a live take.
Result(t,callback) ==
    IF engine # Job(t) \/ (callback # engine /\
        (GuardRetry \/ phase[t] # "retrying" \/ callback + 2 # engine))
    THEN UNCHANGED vars
    ELSE /\ engine' = 0
         /\ bad' = IF callback # engine THEN "retry" ELSE bad
         /\ \E outcome \in {"error","empty","copyFailed","copied","instant","impact"}:
             LET live == phase[t] = "live"
                 copy == live /\ outcome \in {"copied","instant","impact"}
                 launch == copy /\ outcome # "copied"
                 failure == IF phase[t] = "retrying" THEN "kept" ELSE "failed"
             IN /\ clip' = IF copy THEN t ELSE clip
                /\ Set(t, IF outcome = "error" THEN failure ELSE
                          IF launch THEN IF outcome = "instant" THEN "instant" ELSE "flying"
                          ELSE "done")
                /\ head' = IF launch /\ outcome = "instant" /\ head = 0 THEN t ELSE head
                /\ IF live /\ overlay = t THEN
                       IF launch THEN /\ overlay' = 0 /\ UNCHANGED hides
                       ELSE ErrorPanel(t)
                   ELSE UNCHANGED <<overlay,hides>>
         /\ UNCHANGED <<pressed,capture,restarted,sent>>

Arrive(t) ==
    IF phase[t] \notin {"instant","arriving","flying"} THEN UNCHANGED vars
    ELSE /\ Set(t, IF phase[t] = "arriving" THEN "done" ELSE "waiting")
         /\ head' = IF phase[t] = "flying" /\ head = 0 THEN t ELSE head
         /\ UNCHANGED <<pressed,capture,engine,restarted,overlay,hides,clip,sent,bad>>

\* A callback for the previous head cannot pop the next item. Reassertion
\* and posting are one main-thread action, after any modifier wait.
Dispatch(callback) ==
    IF head = 0 \/ (GuardDispatch /\ callback # head) THEN UNCHANGED vars
    ELSE /\ Set(head, IF phase[head] = "instant" THEN "arriving" ELSE "done")
         /\ head' = IF phase[3-head] \in Pasting THEN 3-head ELSE 0
         /\ \E posted \in BOOLEAN:
             /\ clip' = IF posted /\ Reassert THEN head ELSE clip
             /\ sent' = IF posted THEN sent \cup {head} ELSE sent
             /\ bad' = IF callback # head THEN "dispatch"
                       ELSE IF posted /\ (clip' # head \/ head \in sent) THEN "paste" ELSE bad
         /\ UNCHANGED <<pressed,capture,engine,restarted,overlay,hides>>
ManualCopy == /\ clip' \in T
              /\ UNCHANGED <<phase,pressed,capture,engine,restarted,overlay,hides,head,sent,bad>>

\* Fair progress: permission and recognition return, recordings eventually
\* end, and queued work, animation ticks, modifier waits and timers run.
Progress(t) ==
    \/ Permission(t)
    \/ /\ capture = t /\ phase[t] = "recording"
       /\ \/ Stop(t,~pressed)
          \/ \E reason \in {"escape","blip","startFailed"} : Finish(t,reason,pressed)
    \/ /\ capture = t /\ phase[t] = "closing" /\ Stop(t,FALSE)
    \/ Recover(t) \/ Run(t) \/ Result(t,Job(t)) \/ Arrive(t)
    \/ /\ head = t /\ Dispatch(t)
Timers == \E g \in hides : Hide(g)
Next ==
    \/ Restart \/ ManualCopy \/ Timers
    \/ Edge(TRUE,FALSE) \/ Edge(FALSE,FALSE) \/ Edge(FALSE,TRUE)
    \/ \E t \in T :
        \/ Progress(t) \/ Interrupt(t) \/ Retry(t)
        \/ /\ t \in sent /\ Dispatch(t)
        \/ \E callback \in 1..8 : Result(t,callback)

Spec == Init /\ [][Next]_vars /\ (\A t \in T : WF_vars(Progress(t))) /\ WF_vars(Timers)
Safe ==
    /\ bad = "ok" /\ sent \subseteq T
    /\ capture \in 0..2 /\ engine \in 0..8 /\ overlay \in 0..4 /\ hides \subseteq 1..4
    /\ engine = 0 \/ (\E t \in T : engine = Job(t))
    /\ head = 0 <=> (\A t \in T : phase[t] \notin Pasting)
    /\ head # 0 => phase[head] \in Pasting
    /\ \A t \in T :
        /\ (capture = t) <=> (phase[t] \in Capturing)
        /\ (engine = Job(t)) <=> (phase[t] \in Running)
        /\ phase[t] \in {"recording","closing"} => overlay = t
        /\ t \in sent => phase[t] \in {"arriving","done"}
Released ==
    /\ \A t \in T : (phase[t] # "new") ~> (phase[t] \in Terminal)
    /\ (overlay # 0 \/ hides # {}) ~> (overlay = 0 /\ hides = {})
====================================================================
