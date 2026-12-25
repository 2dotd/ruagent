# Agent sessions

Resume an agent with its context: `kiro-cli chat --resume-id <session> --trust-all-tools` (Herdr Link: `kind: kiro-cli`, `args: ["chat", "--resume-id", "<session>", "--trust-all-tools"]`, then accept the trust-all dialog with "Yes, I accept").

| Agent | Tab | Kiro session id |
|---|---|---|
| ru-configload | 2 | sess_cc55f2d8-195c-4093-a9d7-eab8337114f6 |
| ru-hooks | 2 | sess_4c76279a-c8a1-4dd7-a5bb-8b99ad18082e |
| ru-memory-model | 2 | sess_465e400f-1084-4b70-864a-7040bb0a39a9 |
| ru-runtime-loop | 2 | sess_af2a2285-6275-412d-b508-848f82a310ef |
| ru-tui | 3 | sess_60528c77-3745-4cc4-9664-fac3efc6e815 |
| ru-eval | 3 | sess_2b7a3fad-fc6d-40a5-b0e6-4851d1bb13ef |
| ru-tools-mcp | 3 | sess_ebb360c9-cf82-4ee7-bde2-fcf3168d467d |
| ru-rag | 3 | sess_69cf6623-5e23-4951-8ffc-183b30884e60 |
| pusher2 | 4 | sess_92212051-37f1-4393-ae08-54c70b0c3e10 |

The mapping comes from session titles in `kiro-cli chat --list-sessions`. If an agent replies with the wrong context, check its title there.
