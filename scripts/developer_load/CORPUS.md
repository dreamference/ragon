# Replay corpus

The sealed input is sessions.json, SHA-256 `b61313b5e16eff0c1c3cc6d5bd17c20f089a9facdcdfa069e8c071af517cf29a`. Keep the payload in the private kit. Its inputs are the team’s October 6–7 unattended coding runs on publicly identified framework and symbolic-algebra issues, from the earlier seats kit. No interactive account history or evaluation holdout is a source.

Freeze the twelve trace paths in that kit’s b1v4/traces directory. Sort bytewise by relative path, take the first ten distinct recordings and the first six consecutive requests in each. Selection uses no timings, result grades or hardware measurements. Repeated public issues denote different agent sessions. Retain the task, tool schemas, model-visible history and recorded output caps. Drop internal routing fields and IDs. Replace contacts, machine identifiers, home paths, network addresses and attribution text. Each pause is the elapsed time from the previous usage receipt to the final required tool result becoming available. Each input count below is the original server count summed over requests, including reused history; the new server counts the anonymized replay independently.

| Seat | Source SHA-256 | Requests | Input tokens | Output tokens | Pauses before requests 2–6 (s) |
|---:|---|---:|---:|---:|---|
| 1 | 8173c32587db2e4b773579016627b06c4259b2c6e6f3852009f7797daed5a528 | 6 | 70619 | 750 | 0.059, 0.171, 0.06, 0.056, 0.063 |
| 2 | 08810db1cdb6559b9051b540359197363ebe97de672c20f0fff5e9c6c8562a2f | 6 | 85785 | 798 | 0.059, 0.061, 0.059, 0.865, 0.342 |
| 3 | d4e04a16e5b41bfef8116e9362d32e228372f9b8ce8c79e356ca3b3f18e36e5c | 6 | 68595 | 637 | 0.057, 0.204, 0.06, 0.061, 0.279 |
| 4 | bd92a2238a986f26de150ca20eefb8fa364394317f51cfd38875a2dd898e8250 | 6 | 74453 | 538 | 0.108, 0.057, 0.057, 0.059, 0.067 |
| 5 | f522e075a7a89e46afc4aede5647c33fb5a9a05d5cba022179cb0bc823bed41d | 6 | 82902 | 414 | 0.137, 0.073, 0.105, 0.072, 0.075 |
| 6 | 18a73a96a3093001fc77275d1e1269a0f22798afe5fa8f866977d9f3b6f40d76 | 6 | 95797 | 649 | 0.118, 0.192, 0.092, 0.916, 0.087 |
| 7 | 715c337c038b8a07b0ed20465b7060f8c46e1ca6498fc7404d102aa58899ffe0 | 6 | 98064 | 381 | 0.187, 0.175, 0.253, 0.076, 0.284 |
| 8 | 002b123e17ad6c003e5f0bba19cfbb06eeeefecbdf7f48242e162128020c446a | 6 | 87893 | 448 | 0.08, 0.069, 0.064, 0.138, 0.069 |
| 9 | 38aa561c2d116637904cd89b8b0ca3502c4bd008323edd86206b8d640b231d9c | 6 | 87820 | 705 | 0.07, 0.086, 0.857, 0.599, 0.07 |
| 10 | 83123ce7019d16f77d2107743473379ec4b5446d4137e41187df81f700dce7b4 | 6 | 87694 | 182 | 0.112, 0.088, 0.087, 0.113, 0.063 |

Total: 60 recorded requests, 839,622 original input tokens and 5,502 original output tokens. Ten requests are warm-ups. All 50 scored requests have a matched solo control in each round. The two load hours loop this fixed corpus. Their results describe active coding agents with tool pauses.
