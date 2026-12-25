--------------------------- MODULE Capture ---------------------------
EXTENDS Naturals, Sequences
CONSTANTS GuardClose, GuardFresh, GuardUI

\* Two takes, three sequential callbacks each, two buffered WAV slots.
\* A sample tick is abstract: acceptance is at most one tick after the
\* source window ends, publication and UI sampling each take at most one
\* more tick. No scheduler or physical display latency is assumed proved.
VARIABLES take, state, busy, accepted, published, drained, written, failed,
          now, ready, shown, bad
vars == <<take,state,busy,accepted,published,drained,written,failed,now,ready,shown,bad>>

Init ==
    /\ take = 1 /\ state = "open" /\ busy = "idle" /\ accepted = <<>>
    /\ published = 0 /\ drained = 0 /\ written = <<>> /\ failed = FALSE
    /\ now = 2 /\ ready = <<0,0>> /\ shown = <<0,0>> /\ bad = "ok"
Rearm ==
    /\ take' = 2 /\ state' = "open" /\ busy' = "idle" /\ accepted' = <<>>
    /\ published' = 0 /\ drained' = 0 /\ written' = <<>> /\ failed' = FALSE
    /\ now' = 2 /\ ready' = <<0,0>> /\ shown' = <<0,0>> /\ UNCHANGED bad
Active == state \in {"open","closing"}
Accept ==
    /\ state = "open" /\ busy = "idle" /\ Len(accepted) < 3 /\ ~failed
    /\ busy' = "accepted" /\ accepted' = Append(accepted, <<take,Len(accepted)+1,now-1,now-2>>)
    /\ UNCHANGED <<take,state,published,drained,written,failed,now,ready,shown,bad>>
Copy ==
    /\ busy = "accepted"
    /\ IF published - drained = 2 THEN /\ busy' = "idle" /\ failed' = TRUE
       ELSE /\ busy' = "copied" /\ UNCHANGED failed
    /\ UNCHANGED <<take,state,accepted,published,drained,written,now,ready,shown,bad>>
Publish ==
    /\ busy = "copied" /\ busy' = "meter" /\ published' = published + 1
    /\ UNCHANGED <<take,state,accepted,drained,written,failed,now,ready,shown,bad>>
Meter ==
    /\ busy = "meter" /\ busy' = "idle" /\ ready' = <<published,now>>
    /\ UNCHANGED <<take,state,accepted,published,drained,written,failed,now,shown,bad>>
Drain ==
    /\ drained < published /\ drained' = drained + 1
    /\ \/ /\ written' = Append(written,accepted[drained+1]) /\ UNCHANGED failed
       \/ /\ failed' = TRUE /\ UNCHANGED written
    /\ UNCHANGED <<take,state,busy,accepted,published,now,ready,shown,bad>>
Tick ==
    /\ ready[1] > shown[2]
    /\ LET i == IF GuardFresh THEN ready[1] ELSE shown[2]+1
           a == accepted[i]
       IN /\ shown' = <<a[1],i>>
          /\ bad' = IF i # ready[1] THEN "fresh" ELSE IF now > a[3]+3 \/ now > a[4]+4 THEN "age" ELSE bad
    /\ UNCHANGED <<take,state,busy,accepted,published,drained,written,failed,now,ready>>
Time ==
    /\ now < 6
    /\ busy # "idle" => now < accepted[Len(accepted)][3]+2
    /\ (GuardUI /\ ready[1] > shown[2]) => now < ready[2]+1
    /\ now' = now+1
    /\ UNCHANGED <<take,state,busy,accepted,published,drained,written,failed,ready,shown,bad>>
Stop ==
    /\ state = "open" /\ state' = "closing"
    /\ UNCHANGED <<take,busy,accepted,published,drained,written,failed,now,ready,shown,bad>>
Close ==
    /\ state = "closing" /\ drained = published /\ (~GuardClose \/ busy = "idle")
    /\ state' = IF failed THEN "failed" ELSE "saved"
    /\ bad' = IF busy # "idle" \/ (~failed /\ written # accepted) THEN "close" ELSE bad
    /\ UNCHANGED <<take,busy,accepted,published,drained,written,failed,now,ready,shown>>
Next == IF Active THEN Accept \/ Copy \/ Publish \/ Meter \/ Drain \/ Tick \/ Time \/ Stop \/ Close
        ELSE IF take = 1 THEN Rearm ELSE UNCHANGED vars
Spec == Init /\ [][Next]_vars /\ WF_vars(Next)
Safe ==
    /\ bad = "ok" /\ drained <= published /\ published <= Len(accepted)
    /\ shown[2] <= ready[1] /\ ready[1] <= published
    /\ shown[2] > 0 => shown[1] = take
    /\ ~failed => written = SubSeq(accepted,1,drained)
    /\ ~Active => busy = "idle" /\ published = drained
    /\ state = "saved" => ~failed /\ written = accepted
    /\ state = "failed" => failed
Released == <>(take = 2 /\ ~Active)
=======================================================================
