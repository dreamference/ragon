def sum_counts:
  reduce .[] as $turn
    ([0,0,0]; [.[0]+1, .[1]+$turn.input, .[2]+$turn.output]);

. as $root
| .head == $head and .engine == $pin
  and (.turns | all(.[]; (.key == "left" or .key == "right")
    and .start < .end and .input > 0 and .output > 0 and (.session | length > 0)))
  and (.turns | map(.worker) | unique | sort) == ["primary","secondary"]
  and (.turns | group_by(.session) | all(.[]; length >= 3
    and (map(.worker) | unique | length) == 1 and (map(.key) | unique | length) == 1))
  and (.turns | any(.[]; . as $a
    | any($root.turns[]; .key != $a.key and .start < $a.end and .end > $a.start)))
  and (["left","right"] | all(.[]; . as $key
    | ($root.turns | map(select(.key == $key))) as $turns
    | ($turns | length) >= 3 and $root.keys[$key] == ($turns | sum_counts)))
  and (["primary","secondary"] | all(.[]; . as $worker
    | ($root.turns | map(select(.worker == $worker)) | sum_counts) as $counts
    | $root.engines[$worker] as $engine
    | ($engine.stop_tokens | type) == "number"
      and $engine.stop_tokens >= 0 and $engine.stop_tokens <= $counts[0]
      and $engine.counts == [$counts[0], $counts[1], $counts[2] + $engine.stop_tokens]))
  and .revocation.before == 200 and .revocation.after == 401
  and .revocation.control == 200 and .revocation.elapsed >= .revocation.cache_ttl
  and .revocation.cache_ttl > 0
  and .disconnect.visible_delta == true and .disconnect.final_usage == false
  and .disconnect.counts[0] == 1 and .disconnect.counts[2] > 0
  and .restart.before == .restart.after
  and .restart.before.left == .keys.left and .restart.before.right == .keys.right
  and .restart.before.disconnect == .disconnect.counts
