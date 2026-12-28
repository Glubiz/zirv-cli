# Changelog

Generated from conventional-commit subjects (`feat`, `fix`, `perf`, `docs`,
plus `chore`/`refactor`/`test`/`style`/`ci`/`build`/`revert` folded into
Chores) by `scripts/generate-changelog.sh`. Never hand-edit this file --
regenerate a section instead:

    scripts/generate-changelog.sh --section --from <prev-tag> --to <new-tag>

`.github/workflows/cd.yaml` runs that command for every release and commits
the new top section here. A commit subject that does not match
`type(scope)!: summary` (most of the history before this file existed) is
listed under "Other" rather than dropped or guessed at. A `!` right after
the type/scope is the only breaking-change signal this script reads -- a
`BREAKING CHANGE:` footer in the commit body is not parsed. Full-rebuild
command: `scripts/generate-changelog.sh --full`.

## v4.87.0 (2026-12-28)

### Features

- codex app-server approvals bridge (#950 slice 6) (#978)
- reverse-engineering skill mirroring REA (4.64.0) (#926)
- evidence-driven model routing, automatic probes and new-model adoption (4.61.0) (#918)
- every Jev gate is observable, and integer-only legs that cannot act are retired
- panes compact themselves on a Compact verdict
- zirv brand guide, approved by the operator
- a brand-guide skill and an in-repo brand/ convention
- an elevate pass and a life layer for interfaces and films
- rewrite frontend and motion-graphics skills around craft
- built-in skills carry embedded reference files
- discovery-only model candidates for the benchmark (#891)
- read persisted records that lack tier fields (#891)
- benchmark every discovered model, no tiers or hardcoded ids
- add zirv benchmark to find the best stack on this machine
- make the shell edit guard an opt-in [edit_guard] toggle
- lean zirv:worker plugin agent for orchestrator worker dispatches
- lean headless launches drop tools a headless seat never uses
- headless launches are lean by default
- headless cache TTL defaults to 5m
- headless effort defaults to low (4.54.0)
- add goal-driven FAFO experimentation skill (#880)
- clicking a Claude subagent opens that subagent
- auto-start a workflow for programming and investigation sessions
- a workflow awaiting approval shows as a gate wait on the seat
- AskUserQuestion latches a Question wait until the next tool call
- status shows whether the supervisor is on with its harness and model
- keep worker env scrubbed across a pane handover
- withhold secret-shaped env from dashboard worker panes
- withhold secret-shaped env from delegated workers by default
- agent tree, orchestrator dashboard, supervisor, model discovery and approvals inbox (4.42.0)
- add built-in motion-graphics skill
- report optional motion-graphics prerequisites
- classify Hyperframes render as a heavy operation
- add Video artifact kind for motion-graphics renders
- pre-registered larger handoff-thin confirmation (validate/holdout reps 6)
- confirmatory handoff-thin cases and trimmed candidates
- keep cached Jev answers for a week by default
- wire the remaining six jev probe sites (missing-tests, stop-verify, review-disposition, review-dedup, artifact-substance, gate-reclass)
- confirmatory approve-escalate cases and trimmed candidates
- conservative-direction approve-escalate floor candidates
- add crash, judge, approve, intake-plan, inject-screen to jev probe; probe-only floor override
- determinism corpora and campaigns for the remaining twelve Jev sites
- size determinism criteria to detect small stability wins; targeted handoff-thin and intake candidates
- record the screen stage's quality point estimate
- finer intake margin candidates around the 0.2 default
- show d_quality in the candidate summary and results.tsv
- measure intake stability over every acted decision field
- round-2 handoff-thin determinism corpus and campaign
- add `zirv ctx jev probe` floor-determinism measurement verb
- promote on a quality objective
- jev determinism probe backend and corpora
- pair every code review round with a simplify pass
- make the JEV sidebar errors line clickable
- make report.rs cover the issues' definition of done
- stage class filter, split discipline, and a min_pairs plan check
- implement the warm cache mode's uncounted warm-up trial
- implement the optional proposer, testable spawn path
- cohort stratification by corpus task class (#804)
- proxy:decider receipt proof for the Jev intake path (#803)
- bounded, resumable autoresearch campaign runner (#802)
- add pure statistical promotion gate for autoresearch (#801)
- OutcomeRow schema v2 -- direct rows, route metadata
- campaign attribution, spend reconciler, per-site Jev floors
- rot track, rollover distance, Jev section and clock-driven motion
- inline intake plan card replaces the stderr proxy prompts
- wrapped-session dashboard refresh -- 28-col sessions, pane header, limits, per-session workflow (#807)
- [jev] compaction_select keep list for compaction focus (#789)
- [jev] launch_effort gate for the headless effort lever
- force single seat for headless launches
- scope guard fires on shell edits, owes tests up front, lists stated details
- scope-creep guard -- a checkpoint before the first edit, a backstop at Stop
- operator-only headless cost levers -- prompt-cache TTL, effort by intake class, lean launch
- Jev advisory gates for approve, classify, handoff, screening, inject and stop-verify
- usage rollup in jev status (#758)
- zirv-jev-full condition for wrapped-vs-vanilla (#758)
- record outcomes and propose routing recalibration (#757)
- relevance-ranked core memory selection (#760)
- server-side context editing for native Anthropic sessions (#756)
- measure and repo-filter the skill index (#755)
- sync --check CI gate (#754)
- warn on duplicate remember writes (#773)
- intake classification and discipline for wrapped sessions (#753)
- closed-set admin dispatch on the UserPromptSubmit hook
- re-project dispatch-tier advisory onto the metadata-only contract
- re-project memory rerank to the metadata-only contract
- screen memory harvest before the generative helper (#742)
- add harvest_screen and admin_dispatch operator gates
- add private Jev token-saving decisions
- reuse a warm worktree pool for --worktree-reuse (#718)
- honest Claude Code egress allowlist reporting (#727)
- typed per-worker Conditions with reason codes (#723)
- resume workspace setup and gate workers on goal bootstrap
- add declarative worker workspace binding (#729)
- ctx watch, ctx reconcile, worker post-mortem, MCP self tool, agent --manifest (google/ax batch 1) (#730)
- portable cross-model skill library with integration-aware activation (#539) (#708)
- mask sensitive data before model egress (#706)
- choose the default harness by what is installed, and say so (#690)
- route a seat's model tier, and say "configuration error" once
- reuse a passing check whose inputs did not change (#699)
- shift the review rubric and test-first loop into implement (#699)
- cover the script runner and workflow
- make the implement-vs-validate split measurable (#699 phase 0)
- finish the first-run wizard and classify the new commands
- add zirv tour and zirv ctx jev status
- make Jev decisions deterministic: margin gate, frozen intake state, pinned model, decision cache
- gated Jev advisory for review triage, gate reclassification and artifact substance
- Jev supervisor pre-filters and dispatch model tiering, off by default
- proxy clarification and domain tags, leaner intake state, Jev-ranked memory retrieval and harvest gate
- jev::advise as the single gated advisory entry point
- shared Jev decision client and operator-only [jev] config table
- harness proxy -- intake decision via TypeSafe Jev with helper and deterministic fallback
- surface blocked commands in the delegation receipt
- extend the shipped allow list and escape_allow for the worker capability set
- blocked-command observability (Change 5a/b/d, reduced 5c)

### Fixes

- nudge relaunch delivers mail with its delivery envelope (#976)
- an empty PATH entry must not re-open the unfiltered presence search
- only list harnesses whose real CLI can run here
- shell escapes, command args and IDE context are injected user text, not the task
- before-done rulings follow the subagent graph, only a done-vs-not-done ask lifts them, and they name the work journal
- injected text, dead sessions and stray files no longer move the task or the done ruling
- an approve_allow lowering counts as acted for approve_allow
- Jev counter rows are written atomically and only real effects count as acted
- retire the integer-only TypeSafe intake leg
- handoffs, done consults, team plan and the proxy helper keep the task
- the Jev relay pins its own model and bounds each request frame
- the Jev relay forwards only zirv's compiled questions
- pane compaction never types over a draft or blocks the dashboard
- one failed compaction ends automatic compaction for that session
- a failed compaction resumes the same session and suggests a restart
- zirv never restarts a session because of rot; it only suggests
- rot band and recommendation follow the verdict
- fold context-fill pressure into the rot score; restart only after a compaction
- learn the Claude context window from evidence and resolve it once
- opaque floor under GIF compositions; unattended builds never wait on brand approval
- brand guide fingerprint tracks length and degrades; stubs stay untrusted
- correct the life-layer recipes and capture script
- GIF renders carry no grain; motion type chosen with the typography reference
- owner ids over MCP, frame-relative motion type, consistent timing and target rules
- scope the chat view's agent strip to the open session
- parse relabelled choice replies, show the unparsed reply, drop the consult cap (#877)
- orchestrator guard ignores heredocs in $(...) and follows cd (#887, #883)
- route artifact-publishing workers to general-purpose
- launch_effort never lowers effort; reuse guard skips conventions (#874)
- harness notifications are never treated as the user's prompt
- a session-tagged intake row is never cut by the launch window
- the Jev box shows only the intake that launched this seat
- the subagent drive only selects a row that can only be that subagent
- zirv's own helper sessions never auto-start a workflow
- auto-start detect recognises bug reports and investigations
- no USD anywhere in the dashboard
- a subagent never receives its lead's scope checkpoint (#849)
- starting from a task ignores untracked noise
- an active workflow is bound to its session, not the repo
- a Codex approval wait names the command it asks to run
- hold only the modes that show the operator a dialog
- finished subagents of a live session show as idle
- drop USD spend from the orchestrator dashboard
- scope the Jev box to this dashboard's sessions
- every pending operator wait shows in NEEDS YOU
- a binding supervisor done ruling also blocks a Codex Stop
- launch settings wire the Stop and tool-failure hooks while the supervisor is on
- a repo-forbidden ctx.toml no longer silences supervisor rulings
- re-check the routed adapter's read-only floor at launch, scope Anthropic cloud names to their provider
- scrub worker env on refused config, scope cloud credentials to the selected provider
- refuse read-only workers on harnesses with no read-only floor
- a repo-forbidden ctx.toml no longer silences the Bash safety hook
- zirv's own commands run without approval prompts (#845)
- stalled-compaction mail names what it measures (#829)
- inbox returns root-level mail addressed to the session from any cwd (#829)
- count intake rows toward the runtime session a chat attaches to
- attribute exec rows to the live session, and match intake failure rows
- never re-send a relayed request directly, and keep tests off the relay
- count every live Jev request once, under its session
- pad the launch banner box on both sides and start it at column 0
- stop the compaction checkpoint claiming selection is preserved
- restore the hook and safety CLI help that #821 shortened
- fold in the back-squat test findings
- missing Chrome is not a blocker; browser ensure fetches it
- gate doctor on named checks, snapshot transitions with --at
- native video artifact kind, anchored render pattern, skip Hyperframes skill installs
- pin every hyperframes call, drop unverified ElevenLabs path
- extract node_version_meets_floor to satisfy clippy
- narration is Kokoro-only, and clean up setup.rs formatting
- resolve the objective judge's state dir through the injected env
- kill Windows process trees natively instead of via taskkill
- bound the stderr-pump join in drain_stderr_after_exit
- drain stdio MCP stderr deterministically instead of racing a sleep
- compact the launch posture announcement; seat the orchestrator on Opus 5.5
- compare the acted clarify decision, not its raw probability
- drop the probe's no-op --json flag and harden the probe trial
- harden decision_trial exit codes, rep stability and state isolation
- align jev-case labels with the probe's production action names
- keep execute-plan out of the simplify step; scope gate wording
- replace the broken delegation-ledger JEV session closure
- scope the JEV sidebar total to this dashboard's own session
- keep the intake cursor inside the box at an exact-width wrap
- wrap the intake prompt/clarify boxes and restore empty-Enter
- clean report paths, reproduction --dir, and per-stage noise
- classify the research/spend verbs and document the new proposer call site
- accept run.py's cache-token field spelling on a Receipt
- a resumed headless session no longer appends a second Direct outcome row
- case-fold patch-scope matching and refuse traversal/absolute paths
- reject a proposed candidate id that collides or is malformed
- an orphaned retryable crash retry no longer vanishes or gets treated as resolved
- re-hash evaluator drift before every dispatch, not just at stage boundaries
- explicit child env + jev_ran from the production receipt (P3, P4)
- timeout paths never drop or misreport an agent receipt (P1, P2)
- integrate against the real promote gate, fix path/budget/dispatch bugs
- SpendReport Money fields always present, never omitted
- compaction_select costs nothing when off and never stalls the pump
- scope-guard shell checkpoint skips read-only commands, staged new files, sub-second rewrites
- headless clarify line stops telling unattended runs to ask the user
- read-only approve skip excludes git remote/reflog writes and --output
- the Jev approve gate makes no call under dontAsk
- headless effort is sticky per conversation, and compaction launches get the levers
- review findings on the headless levers and the missing-tests gate key
- PR #788 review findings -- headless allow, usage cache, compaction deadline, missing-tests gate key
- never launch a real browser from the unit-test suite
- address release review findings (#754 #756 #757 #759 #773)
- native-parity row for workflow calibrate (#757)
- classify prompt.intake_discipline as narrow-only (#753)
- re-project handoff and harvest gates onto metadata-only facts (#759)
- review findings for the intake floor and staged rollover sockets
- probe Windows Program Files/LocalAppData for Chrome and Edge (#678)
- stage rollover successor socket under the seat short (#681)
- floor intake complexity by request size; v7 stated-detail check
- match punctuated remember markers; bump 4.25.0
- launch headless browsers with a disposable profile; stop probe argv races
- apply the proxy's decided seat model to the native pane (#703)
- discover launchable browsers, including macOS bundles (#678, #676)
- record native-subagent review runs toward the gate (#685)
- record measured native Jev context savings
- keep the proxy workflow live for the launch that actually runs, close credential asks properly
- give headless Worker/Single seats a skill pointer instead of the full index
- gate the frontier proxy seat on complexity/risk, name the started workflow
- keep supervisor notices out of JSON receipts
- keep review dispatch private and preserve evidence
- share goal budgets and keep workflow reviews inline
- classify the worktree pool keys as narrow-only (#718)
- scope WebFetch/WebSearch to the egress allowlist in the launch argv (#727)
- claim a reusable worktree under a lock and age it from idled_at (#718)
- resume a ghost-parked seat without opening a handover (#721)
- validate and report the egress allowlist honestly (#727)
- drop unwired condition reasons and test the condition surfaces (#723)
- recognize a ghost-parked seat on mail/nudge addressing (#721)
- migrate workspace setup progress with repository state
- remove unsupported GPT-5.4 mini (#732)
- deterministic workflow triggering; steer wrapped sessions and subagents to skills (#714)
- resolve thin-margin complexity/risk answers upward in the proxy intake (#709)
- stop repeated wrapped-session permission prompts (#712)
- preserve source sessions when automatic rollover fails (#711)
- address review findings on the three terminal and intake fixes
- floor complexity for an explicit parallel/multi-agent delegation request
- keep a drag-selection highlight across ticks, and give the proxy intake prompt a real cursor
- re-prompt instead of skipping the proxy on a blank first line
- stop overriding the operator's own claude permission mode
- run the proxy intake on the native runtime too
- fail fast when the harness is not installed (#690)
- pin the hook-install fallback test to an injected machine
- select and scroll together, and copy only the pane (#697)
- collapse the first-run harness storm and stop claiming success without one
- name the harness, the config layer, and the package manager
- accept --version, mark the machine configured, repair a partial .zirv
- correct package metadata and make release templating robust
- dispatch tier override carries the whole tool input in updatedInput
- keep the deterministic frontend trigger byte-identical when the Jev gate is off
- approvals never become findings, no auto-dismiss of Critical/Major, wider test-runner safety net
- drop the removed harnesses field from the typesafe wrapper test
- memory reranking never truncates or drops candidates when Jev is off or silent
- keep Question::noul allowed as dead code until its intake caller lands
- append Jev decisions atomically and re-point the parity matrix at the moved tests
- proxy derives execution from complexity and launches a single seat
- narrow launchctl SSH agent access
- silence safe command permission prompts
- preserve pipe structure across a keyword-stripped segment head
- keyword-aware segment candidates and docker/kubectl exec decoding

### Performance

- skip the attention lock round trip when no Approval is pending
- session supervisors relay Jev calls over one keep-alive connection
- the Jev approve gate skips read-only local commands
- benchmark-to-fix loop rounds 1-5 and long-session rot fixes (4.30.0)
- skip the adapter readiness probe unless help renders; widen recursive-delete of own temp scratch

### Documentation

- record codex app-server protocol facts and steered mail framing (#950) (#973)
- scope Windows dev-machine notes to Windows (#928)
- record the operator's kill of the Jev artifact text tier
- Jev cannot judge artifact substance from text (Stage 1 r2)
- the logo is logo.png, used as-is
- revise the brand guide to the approved site redesign
- FAFO round 2 -- lean headless tools and zirv:worker
- FAFO part 3 -- macOS validation and headless levers
- XL benchmark noise floor
- FAFO record on worker-prompt speed/cost/quality levers
- README covers the dashboard follow-ups
- describe the relay's no-resend fallback
- record the workflow gate, probe and platform gotchas
- keep the why, drop the history in comments
- record the native worker, terminal, transcript and path gotchas
- keep the why, drop the history in comments of native_account..worktree, rollover and session
- record the catalogue, mail and memory bank gotchas
- keep the why, drop the history in comments of agent_manifest..model_window, api and mcp
- record the wrap and exec pty and harness gotchas
- keep the why, drop the history in comments
- keep the why, drop the history in comments
- record the config, agent and chat harness gotchas
- keep the why, drop the history in comments
- record the prompt, compile, policy and permit gotchas
- keep the why, drop the history in comments
- record the dash terminal and platform gotchas
- keep the why, drop the history in comments
- record the safety and hook bypass and harness gotchas
- keep the why, drop the history in comments
- point the critical-file list at the split modules
- record why native MCP keeps bounded transport
- catalogue row for motion-graphics; heavy permit applies only to zirv-run commands
- document the motion-graphics skill
- research note matches Kokoro-only narration
- narration is Kokoro-only in the motion-graphics intent
- motion-graphics plan
- motion-graphics intent; research notes live in .zirv/work
- move motion-graphics note to its workflow folder, add audio
- motion graphics from wrapped agents
- say what each tree-kill snapshot actually adopts
- final Jev determinism reports and findings
- record the Jev determinism noise finding
- Jev determinism campaign results and findings
- state when the screen d_quality point matches the gate's own comparison
- list the research and spend verbs under Features
- document the built runner and add a sample report
- drop leftover internal-process wording from plan.rs
- document [stages.*] classes, split discipline, and the min_pairs check
- document zirv workflow research next to workflow spend
- spend reconciler is zirv workflow spend
- autoresearch design for #799-#805
- README tagline and measured-cost section from the round-7 benchmark
- compaction_select references its own issue #798
- round 7 full-grid results; chain wall excludes stagger pacing
- round 6 and r6-t24 results and findings
- round 5, 5b and 5b-t24 results and findings
- drop the 4.24.0 handover now that verification is done
- split the 4.24.0 handover under the entry size cap
- handover for the unfinished 4.24.0 release verification
- drop the last pointer to removed result files
- drop the committed result reports and CSVs
- summarise the benchmark as a headline claim
- rerun against superpowers vanilla with zirv 4.21.0 and large tasks
- plan Jev savings implementation and validation
- separate review convergence facts from reuse eligibility
- preserve accepted intent artifact
- specify optional Jev savings and fallback contracts
- define optional Jev savings scope
- measure what wrapping a session costs (zirv vs vanilla claude)
- note that extra_allow can re-widen the egress allowlist (#727)
- document tour and ctx jev status where the gates require it
- spec for built-in safe-command policy and blocked-command observability
- disclaimer, ctx module boundaries, latency targets, generated changelog (#430, #431, #432, #433)

### Chores

- advise_gated counts reached and eligible through pass()
- share the resource directory table between disk and embedded bundles
- one const for the lean headless tool list; unwedge the routing test
- bump version to 4.43.0
- simplify the dashboard follow-ups
- bump version to 4.42.1
- share the worker scrub-env decision-log write
- bump version to 4.41.10
- bump version to 4.41.9
- bump version to 4.41.8
- remove the never-set native pane selection fields
- bump version to 4.41.7
- bump version to 4.41.6
- bump version to 4.41.5
- bump version to 4.41.4
- anchor the unwrap check on the test module
- split wrap.rs by responsibility
- split hook.rs by hook event and gate
- split exec.rs by responsibility
- split safety.rs by responsibility
- bump version to 4.41.2
- share the SSE frame reader and error builders in transport.rs
- rename optimize.rs to surface_collect.rs
- drop the duplicate truncate_bytes, rename compaction's truncate_chars
- remove unwired native pane and footer-hint scaffolding
- share the create-only private writers with spawnreq and permit
- co-locate tests with the code the splits moved
- merge rollover.rs and rollover_runtime.rs into rollover/
- split runtime/tools/mod.rs by responsibility
- split ctx/config.rs by responsibility
- split dash/mod.rs by responsibility
- split adapters/mod.rs by responsibility
- split workflow/engine.rs into a directory module
- split ctx/sessions.rs into a directory module
- split runtime/native.rs into a directory module
- split ctx/agent.rs into a directory module
- generic config narrowing and shared tool validators
- share duplicated helpers across modules
- drop stale dead_code allows and dead items
- drop dead dash code and share one now_ms helper
- trim unused deps and redundant CI work
- bump version to 4.41.0
- bump version to 4.40.0
- accept either restart outcome in the goal whole-run deadline test
- pin the Windows state dir inside the redirected test home
- make dash pane/spawn timing tests deterministic, ignore live Jev battery
- cover gate-reclass per-item floors on an answered probe rep
- drop campaigns for the two text-bearing gates sites Jev never answers
- size determinism campaign ceilings and caps from observed per-trial cost
- extract shared jev question/action fns for crash, judge, approve, intake-plan, inject-screen
- extract hook/review/engine Jev site questions, floors and action rules
- bump version to 4.38.0
- size the intake campaign's ceiling and caps for six candidates
- cover the jev-determinism campaign manifests in the plan sweep
- size the handoff-thin round-2 per-trial ceiling to fit its budget
- extract shared question/floor/action fns for probe reuse
- keep the Jev description fixture under the inline argv budget
- bump version to 4.36.0
- drop redundant ubuntu legs and a wasted CD release build
- inline unit tests for schedule and reconcile
- stop the proposer tests shelling out to python
- split run.rs's three natural seams into sibling files
- jev::floor unit tests, jev.floors env/repo-forbidden tests
- regenerate CLAUDE.md from canonical context (#754)
- bump 4.27.0
- bump 4.26.0
- provider live-evidence manifest tooling and the frontend acceptance scenario (#592, #610) (#675)
- release 4.24.0
- remove load-sensitive timing and repo-root leaks (#669, #713, #450)
- bump to 4.22.0
- bump to 4.21.0, document the proxy seat tiers, skill pointer and temp-dir deletes
- bump version to 4.20.0
- use the shared lock guard for the worktree store (#718, #728)
- share one advisory-lock guard across ctx state stores (#728)
- prove the nudge path resumes a due ghost park in place (#721)
- isolate Claude score fixture from operator adapter settings
- bump version to 4.11.0
- bump version to 4.8.0
- drop the dead-code allow on Question::noul now that intake calls it
- cover the typesafe wrapper's delegation to jev::ask
- 4.4.0

### Other

- 4.87.0: a zirv wrap session hosts the web UI when no dashboard does (#1002)
- 4.86.0: web UI control of zirv wrap sessions (screen, send, interrupt) (#1000)
- 4.85.0: live screens of other dashboards' sessions in the web UI (#997)
- 4.84.0: control other dashboards' sessions from the web UI (#996)
- 4.83.0: browser control of the dashboard's own sessions (#994)
- 4.82.0: local web UI for all zirv sessions (#993)
- 4.81.0: several repos as seats in one dashboard (#991)
- 4.80.2: approvals hook accepts decisions only from an ancestor dashboard (#990)
- 4.80.1: update Rust crates and GitHub Actions (#989)
- 4.80.0: fix supervisor ask option keys (#983) and before-done supervisor loop (#986) (#987)
- 4.79.0: zirv improve, a self-improving loop for skills, instructions, context and memory (#985)
- 4.78.0: fix supervisor DNS not_done (#981), dashboard mouse selection (#980) (#984)
- 4.77.0: an operator allow overrides a built-in safety ask (#982)
- 4.76.0: fix supervisor, write-guard and workflow bugs (#979)
- 4.74.0: T3 wave 6: promote on correctness, steer and interrupt codex app-server turns (#971)
- 4.73.0: T3 wave 5: live codex rate limits, eval as research evaluator, checkpoint index fix (#967)
- 4.72.1: tests find the zirv binary under Rust 1.100's build-dir layout (#968)
- 4.72.0: T3 wave 4: PR-watch poller and auto-register, codex app-server turns (#965)
- 4.71.0: T3 wave 3: checkpoint auto-capture and restore, eval paid replay, codex app-server codec (#964)
- 4.70.0: T3 wave 2: checkpoints, PR watch, eval corpus, judge failure logging, MCP hints (#962)
- 4.67.1: mask the whole span when an entropy match overlaps an encoded secret (#961)
- 4.69.0: fix stale supervisor rulings, ruling leaks, verify on nested repos, memory init, paste-blocked (#960)
- 4.68.0: CI-parity verify discovery from GitLab CI and GitHub Actions (#958)
- T3 wave 1: prompt-cache TTL, encoded secret masking, side-call usage gate (#959)
- 4.66.0: typed --network grant for workers; zirv ctx run in codex sandboxes (#932, #933) (#934)
- 4.65.1: stop background spawns opening terminal windows on Windows (#930)
- 4.65.0: stop the harmless safety prompts from #927 (#929)
- 4.63.0: fewer irrelevant permission prompts, fix #921-#924 (#925)
- 4.62.0: fix 13 open bug reports (#920)
- Release 4.53.0: validated cost, speed and quality fixes; NEEDS YOU keeps subagent dialogs; prompt de-dup (#882)
- Release 4.52.0: auto-started workflows carry step context, abandoned ones close, hook classification bounded (#878) (#879)
- Release 4.51.0: cost, speed and quality fixes from the 4.50.0 analysis (#876)
- Release 4.49.0: edit guard and Edit-tool worker rule cut scripted-splice repair loops; benchmark compliance columns (#873)
- Release 4.48.0: MCP tools visible again, leaner headless context, classifier and benchmark harness fixes (#872)
- Release 4.47.0: supervisor asks rule again, Jev in workers, valid Jev benchmarks, proxy validation gate, Windows fixes, subagent log (#871)
- Release 4.46.0: supervisor card, Codex idle, NEEDS YOU confirmed dialogs, supervisor budget, inbox socket (#867)
- Release 4.45.0: /settings session scope, proxy overrides and stats, resumed-seat transcripts, Windows CI (#861)
- Issue sweep: safety, dashboard, Jev, supervisor and /settings (4.44.0) (#858)
- bench(autoresearch): retune the 4 real campaigns so plan says valid
- bench(wrapped-vs-vanilla): give every split a long_session task
- bench(autoresearch): docs, README, and a real do_one_run integration test
- bench(autoresearch): campaign manifests for #803/#804/#805
- bench(autoresearch): intake decision-case corpus and decision_trial.py (#803)
- bench(autoresearch): run.py trial mode, corpus.toml, t25 long-session chain (#801 #802 #804 #805)
- bench: run.py comment for the round-7 gate keys
- bench(jev-3way): give zirv-nojev the same headless proxy intake as zirv-jev-full
- bench: t24b_long_haul states what steps 9 and 14 test
- bench: a usage limit ends a zirv run like a vanilla one
- bench: zirv-jev-full turns on the #781-#786 Jev gates; zirv conditions get the headless levers
- bench: wrapped-vs-vanilla harness, tasks t16-t24 and 2026-09-24/25 fix-loop results

## v4.0.2 (2026-09-16)

### Fixes

- launch a native successor from a wrap seat instead of parking (#632) (#662)

## v4.0.1 (2026-09-16)

### Fixes

- send the prompt once and recover an overflow with no settled boundary (#649, #647) (#661)

## v4.0.0 (2026-09-16)

### Other

- Release preparation: native harness coming soon (#469) (#493)

## v3.48.0 (2026-09-15)

### Features

- expose scoped read-only MCP tools for wrapped hosts

### Fixes

- patch Rustls advisory and synchronize nudge test readiness

## v3.47.0 (2026-09-11)

### Features

- health-aware routing slice 2 -- degraded phase, shared-endpoint aliases, single half-open trial, partial-stream handoff reconciliation (#455)

## v3.46.1 (2026-09-10)

### Fixes

- clear Approval mid-turn and price the seat + native subagents in session spend (#456, #457)

## v3.46.0 (2026-09-10)

### Features

- park the displaced harness and resume its own conversation on the return

### Fixes

- resume the harness's own conversation after a failed rollover (#462)

### Chores

- 3.46.0 (parked-harness return is a feature, not a patch)

## v3.45.0 (2026-09-10)

### Fixes

- tolerate missing Linux sandbox dependencies and report chat launch failures (#461)

## v3.44.0 (2026-09-10)

### Other

- 3.44.0: delegation receipts + persisted worker reports (#452, #454), health-aware routing slice 1 (#455), zirv works from $HOME (#459)

## v3.43.0 (2026-09-10)

### Other

- 3.43.0: migrate durable vault facts into .zirv/memory and remove the Obsidian vault (#451)

## v3.42.0 (2026-09-10)

### Other

- 3.42.0: bundled [[output.filter]] defaults and compact_search on by default (#449)

## v3.41.0 (2026-09-09)

### Other

- 3.41.0: operator [[output.filter]] compaction rules (#417) + claude/codex endpoint overrides (#395) (#448)

## v3.40.0 (2026-09-09)

### Chores

- push the Homebrew formula with a tap deploy key instead of a PAT (#446)

### Other

- 3.40.0: zirv ctx ask (#310) + native pre/post tool hook seams for copilot, droid and gemini (#418) (#447)

## v3.39.0 (2026-09-09)

### Documentation

- exhaustive grouped Features section derived from the command surface (#407) (#444)

### Other

- 3.39.0: README supported harnesses and models section; gpt-6-astra as an OpenAI ladder rung (#445)

## v3.38.1 (2026-09-09)

### Chores

- require a version bump only when shipped code changed (3.38.1) (#443)

## v3.38.0 (2026-09-09)

### Other

- 3.38.0: rollover terminal row + source resume (#440), dash kill ownership (#435), safety tokenizer + |& (#421), codex resume_target (#303), zirv ctx learn (#425) (#442)

## v3.37.0 (2026-09-09)

### Other

- 3.37.0: discover pass (#423), hook audit + status (#424), hook integrity (#420), compaction-ratio + test-presence + security-scan CI (#426 #428 #429), gh/glab template strip (#416), opt-in search compaction (#414), reuse probe fix (#435) (#441)

## v3.36.0 (2026-09-08)

### Other

- 3.36.0: rtk-derived compaction release -- never-worse guard, grouping, dedup, JSON, diff scope, test extractors, savings ledger, updatedInput seam (#437)

## v3.35.0 (2026-09-08)

### Other

- 3.35.0: overcomplication guard (#406), kill contract (#403), read-only advisory notice (#399), compacting attention (#379) (#436)

## v3.34.1 (2026-09-08)

### Fixes

- banner roster omits harnesses whose binary is confirmed absent

## v3.34.0 (2026-09-08)

### Features

- audit a worker's claimed deliverables against git and give a failed contract its own exit code

### Fixes

- review round 1 -- fail-closed envelope roots, audited recovery reports, configured crash-witness retention, untracked-directory deliverables
- read-only codex panes can deliver mail; settled panes that sent none get a transcript-derived report (#402)
- let a fable seat roll over, admit stale weekly readings, force a blocked reactive rollover after a grace (#401)
- keep crash witnesses through session listing, terminate headless children as a process group, permit liveness by pid and start time
- refuse operator and harness homes as workdirs, resolve symlinks in envelope containment, peel time/caffeinate/busybox

### Chores

- bump version to 3.34.0

## v3.33.0 (2026-09-08)

### Fixes

- envelope scope kinds must match, empty hook cwd falls back to the process directory
- command -v/-V are resolution queries, exec skips fd redirections
- collision-resistant repository slug with one-shot state migration
- peel xargs/command/builtin/exec, ask on project secret files, enforce the delegation envelope consistently
- atomic config writes, confined restore destinations, typed objective steps, README completeness checks
- prune archives ignored content; verify reads git paths NUL-delimited
- mask secrets in every runner-generated line

### Chores

- tolerate a one-second clock tick in the codex rollout readout
- bump version to 3.33.0
- modern actions, release provenance attestation, advisory job, anyhow 1.0.104

## v3.32.0 (2026-09-08)

### Features

- Qwen Code adapter (#389)
- Factory Droid adapter (#388)
- GitHub Copilot CLI adapter (#387)
- OpenCode adapter (#385)
- Gemini CLI adapter (#384)
- Pi coding-agent adapter (#386)

### Fixes

- review fixes for the wave 1-2 adapters

### Documentation

- vault pages for the wave 1-2 harness adapters

### Chores

- bump version to 3.32.0

## v3.31.0 (2026-09-07)

### Features

- resolve the billed provider per launch from the pinned model (#383)
- model catalogue module (#381)
- shadow transcript source for snapshot and SQLite harnesses (#382)

### Fixes

- derive the shadow cursor from the shadow itself, not a sidecar file
- drop the invented codex window, add per-vendor as_of
- sqlite shadow sync reads WAL live instead of via immutable=1

### Documentation

- wave-1 foundation pages; catalogue dead-code note names its real callers

### Chores

- bump version to 3.31.0

## v3.30.0 (2026-09-07)

### Fixes

- a zero drain share takes nothing; loop the reap-hold test on the hold, not the text
- fair drain shares, hold the reap for queued output, throttle the inline facts
- an agent step skipped for this platform never lowers the process priority
- apply the worker posture at dispatch, never inside a supervisor
- swap facts snapshots every tick and move the pool read off it
- stub the version-resource embedder on non-Windows hosts
- embed VERSIONINFO, publish checksums, verify zirv update
- give the operator's seat scheduling priority over its own workers
- keep the tick off the disk so typing stays responsive

### Documentation

- state the host-gated cross-compile behaviour of the version resource honestly
- record the 3.30.0 dashboard tick, scheduling posture and release hardening

## v3.29.1 (2026-09-07)

### Documentation

- add community standards files (license, code of conduct, contributing, security policy, issue and PR templates); bump to 3.29.1

## v3.29.0 (2026-09-07)

### Features

- add `zirv update [--version x.y.z]` self-update from GitHub releases; bump to 3.29.0

## v3.28.0 (2026-09-07)

### Features

- prompt-gated `zirv ctx config show|set|add` for ~/.zirv/ctx.toml; remedies name the command (#373)

### Fixes

- sent_since matches a worker's full-uuid sender by short id and ignores zirv system notices (#369 review)
- early pane death mails exit tail and ledgers failed; reminder honours a worker's own report mail; exit evidence carries the output tail; reap releases the writer permit (#368, #369)
- warn that codex read-only seats cannot build; test/verify auto-spawns are writing seats (#371)

### Documentation

- mirror the ctx config verb in the skill template, its fixtures and the enforced verb list (#373)

### Chores

- point repository references at the renamed Glubiz/zirv-cli
- bump to 3.28.0

## v3.27.1 (2026-09-07)

### Fixes

- publish releases draft-first so assets land before immutability; skip an already published version; bump to 3.27.1

## v3.27.0 (2026-09-07)

### Fixes

- read-only codex workers carry exactly one --sandbox flag; surface a pane that exits right after launch
- keep the mail sender tracked until confirmation or child exit; persist the settled-report latch (#363)
- confirm pane mail submission, hook mail marker, read-only status, settled-pane report-back (#363)
- stop rendering the interactive pacing prompt as a pane header error; truthful codex usage hint
- name a linked worktree's own gitdir as a codex writable root, warn on Windows (#364)
- track serial libtest verdicts across interleaved output, compact repeated git warnings (#361)

### Chores

- bump version to 3.27.0

### Other

- Create FUNDING.yml

## v3.26.0 (2026-09-06)

### Features

- compact tool output with reversible retrieval and PostToolUse rewrite

### Fixes

- round-2 review -- nested pipe wrappers, git global flags, summary splice, --bytes end
- failure-first summaries, reader-safe compaction scope, byte-exact reads
- expand and narrow-rule the compact-run wrapper, never replace it
- restore full-bank key precedence for memory retrieval; clamp the workflow-context marker
- protect verification and bound protected-list counts in the handoff carry-over
- resolve the read-only pane floor against the real CLI surface, not req.interactive
- orchestrator-side token trims plus three audited memory/inbox/search caps
- bound every unbounded capped-layer surface in track B
- zirv ctx run --compact is a transparent launcher
- interactive read-only panes must not carry exec-only ignore flags
- never retry a dead endpoint probe (3.25.0 startup freeze)

### Documentation

- sync status-default wording and the handoff/contract review-round fixes
- 3.26.0 token efficiency release -- active work, journal, decisions, known issues
- zirv ctx status is brief+diff by default, --full for the whole report
- list the new output and run ctx verbs (ZCHK-DOC-VERBS)

### Chores

- bump version to 3.26.0

## v3.25.0 (2026-09-06)

### Fixes

- floor a pane handover's rollout pin before the successor spawns
- never redirect an operator's explicit --transcript
- builtin checks key applicability on the repo, not on a file
- a dry run does not check a step this OS never runs
- a dry run resolves what an earlier step captures
- a handover drops the previous child's codex rollout pin
- price a pane off its own cwd, not the dashboard's repo
- re-resolve a transcript that does not exist while the child runs
- taskset and chrt no longer swallow the command they launch
- joined destination flags no longer bypass the operator ~/.zirv deny
- pace.collector_max_age_secs is repo-forbidden, not narrow-only
- release the provider reservation on the two pre-launch refusals
- pin that every ZIRV_CTX_PACE* name the crate uses exists in ENV_MAP
- a stale-but-available usage reading ranks on its real headroom
- a repo layer may not choose the pacing gate's own fallback reading
- gate the rot restart on the restart chain
- deliver the interactive handoff off argv
- bound the distiller's stdout capture
- write the nudge and stall markers atomically
- sweep a dead session's published socket path
- never clobber a restart-chain record this build cannot parse
- write a permit slot's child pid atomically
- bound the orchestrator-block read on the hook hot path
- retain 30 days of safety-decision buckets and read them once
- lock the attention ledger's read-modify-write
- word a cadence finding from the sign of its z-score
- size stripped thinking blocks from the reported thinking tokens
- read subagent spend from the subagents directory
- dedupe the usage-window folds by API response too
- count claude transcript usage once per API response
- teach both deletion classifiers PowerShell's ri alias
- docker and aws teardown verbs ask like their prune siblings
- see through ordinary launcher prefixes to the program they run
- deny direct writes and deletes under the operator's ~/.zirv
- find cmd.exe's inline-command switch after its leading switches
- unwrap every PowerShell -Command abbreviation, not just the full spelling
- add `zirv init --yes` and refuse a non-TTY init before writing
- reject an unknown key under a step's options
- --dry-run rejects an unresolved placeholder too
- clamp a repo-only harness reserve to the global floor
- refuse a drive-relative shortcut target
- a concurrent block substitutes like a single command
- refuse a tag containing a comma
- screen the committed shared bank as hard as machine-local mail
- journal and restore every body an overwrite removed
- refuse a key with an embedded newline on every tier
- forget reports the keys a stray file still claims
- split the codex state-dir seam by cfg so no return is needed
- a pane delegation writes its own ledger row
- resolve the rollout codex actually minted, and pin it
- the dashboard footer's session spend counts only this session
- price gpt-6-astra at the sol tier
- a builtin self-check that does not apply here is not a failure
- stage a restore's copy before removing the destination
- never prune the backup run a restore is reading
- an armed dash prefix followed by a modified key is not a chord
- Ctrl+Alt+<x> keeps its control bit through the dash Alt fast-path
- the durable objective spend is monotone, never overwritten by a restart
- a zero token ceiling refuses admission instead of running unbounded

### Documentation

- audit round 2 -- active work, journal rotation, decision log, known issues residuals, state layout
- interactive handoff delivery off argv, and wrap's restart chain
- usage dedup by API response, the subagents directory, thinking fallback
- record the 2026-09-06 safety audit fixes A1..A6
- audit round A-2 -- runner, shortcuts, init and harness reserve
- forget outcome, shared-bank screen parity, journal before_bodies
- pane delegations write their own ledger row, codex rollout pinning, footer spend filter
- not-applicable builtin outcome and setup restore safety
- zero ceilings refuse admission, objective spend is monotone, chords are unmodified

### Chores

- rustfmt the split credential fixtures
- drop the repo argument at the unix-only budget-enforcement call sites
- cargo fmt over the review-round fixes
- give the socket-path sweep test a process-unique endpoint name
- bump version to 3.25.0

## v3.24.0 (2026-09-06)

### Features

- remove headless as a spawn topology -- pane, or inline, never invisible
- spawn requests carry supervision ceilings; file drops cannot widen

### Fixes

- review round 1 -- pane deadline safety, snapshot scan floor, requester identity, pane-fulfilled reviewer seat
- T4 supervisors -- transcript growth is progress, the stall nudge is delivered, live capacity text survives, handover acks are not stale, the crash witness outlives a failed resume, loop mail is edge-triggered
- unix-only budget test follows the throttled enforce_pane_token_budgets signature
- #354 review -- throttle budget sweeps, scope error acks, stabilise the cursor, and stop clean exits pinning the warning
- automatic rollover and work balancing actually distribute work
- T7 review round -- terminal-status resurrection, baseline-blind gates, frontend scope, cache-hit denominator, review recurrence, degraded deploy tier, cmd-shim argv, doc/version-bump scoping
- memory/task/search/status/context untrusted-content and race fixes
- rot token gate reads real context, not cumulative spend
- fix substitution ordering, fallback context, cd parsing, and 6 more script-runner findings
- close five escape-classifier gaps and deny model-driven permissions compile writes

### Performance

- #354 A1-4 -- the delegation ledger is re-priced only when it changed

### Documentation

- review round 1 -- spawn-request system prompt and timeout clamp, pane deadline fixes, capacity snapshot throttle and requester matching, --force limitation
- agent spawns are never headless -- dispatch rule, spawn-request ceilings and file-drop strip, review-run argv, decision log; fix the dangling Supersedes link
- inline supervision vs pane attachment; headless is a launch mode
- audit release -- script runner, safety, scheduling/rollover, supervisors, memory, rot/adapters, workflow, dash contract changes; decision log, known issues, active work, journal

### Chores

- the drive-relative join escape test is Windows-only
- bump version to 3.24.0
- rustfmt the unix-only budget test
- #354 A2-3 -- the dashboard inspector asserts its subject short id as well as its kind

## v3.23.0 (2026-09-05)

### Features

- #354 phase 5 -- attention notices, error acknowledgement with counts, dashboard inspector
- #354 phase 4 -- one action table, ^A p palette, help as read-only palette, uniform Esc/Enter, first-run tip
- #354 phase 3 -- shared scrollable dialogs, overlay hits, context menu, inspector, real restore
- #354 phase 2 -- attention glyphs from cached status, done-unread acknowledgement, retained ended rows, shared group fold
- #354 phase 1 -- 44-column sidebar contract, group tree, disclosure, pure hit-testing and clickable rows

### Fixes

- #354 unix-only tests follow the ErrorLog and kept-request signatures
- #354 final review -- stale-snapshot overlay hits never synthesize keys, the tip-dismissing Esc is consumed

### Documentation

- #354 Active Work, Work Journal, five Decision Log entries, module map; bump to 3.23.0
- #354 UX audit, real captures, and the approved 200x50 dashboard design

## v3.22.0 (2026-09-05)

### Features

- wire the source-aware action matrix and cadence into real callers
- [screen] config table for the repetition-dominated thresholds
- #311 zirv ctx loop self-paces its cadence when nothing changes
- memory write-cadence signal (issue #272 design item 4)
- #311 add supervise.loop_backoff_ceiling_secs, narrow-only downward
- wire screen_prefix into score.rs's fallback tail screening
- screen.rs round 2 -- truncation finding, role-marker/invisible-unicode/opaque-run/repetition markers, source-aware action matrix
- #294 add zirv ctx measure verb
- #294 add ToolCallRead/ToolCallEdit events for zirv ctx measure
- add a built-in self-check registry (ZCHK-*) run by zirv verify
- journaled reversible writes, promote/rollback, --if-unchanged, session tier

### Fixes

- #295 review round 2 -- per-bank lock on every writer, state-dir lock files, legacy session-dir cleanup
- #272 review round 2 -- apply [screen] thresholds to handoff screening
- #272 review round 1 -- apply [screen] thresholds on every screening surface
- #295 review round 1 -- session gate fallback, if-unchanged lock, rollback conflict check, journal-error propagation, single-record rollback, session-id collision, refresh cleanup

### Documentation

- #295 round-3 review residuals -- legacy session-dir per-key forget and dedupe, timing-based lock test
- batch 7 -- consolidate Active Work, rotate Work Journal, record residuals in Known Issues
- screen.rs round 2 -- markers, action matrix, memory cadence, [screen] config
- #311 zirv ctx loop self-pacing cadence
- #294 measure verb, new events, decision + work journal
- document the built-in self-check registry and its verb anchors
- issue #295 -- memory journal, session tier, rollback/promote, round-trip guard

### Chores

- ignore the shared-memory --if-unchanged lock file under .zirv/memory/
- integrate #311 -- allow-list supervise.loop_backoff_ceiling_secs as narrow-only in ZCHK-FORBIDDEN-WIDENING
- integrate #294 + #295 -- classify memory promote/rollback as mutating, list measure in the doc verb anchor
- run zirv verify --builtin from the branch binary
- bump to 3.22.0 for harness batch 7

## v3.21.0 (2026-09-05)

### Features

- supervise.orchestrator_writes posture (allow/advise/deny, default advise) replaces the unconditional orchestrator write deny
- usage headroom ranks harnesses but never refuses or delays a spawn; initial launches skip the pacing wait
- #358 T6a -- harness pool view in status (text + --json) and the dashboard aggregate row
- #358 T5 -- automatic fenced meta-orchestrator rollover through the handover seams, exhaustion parking, pool decision events
- #358 T4 -- logical orchestrator seat with fencing generation, rollover decision policy, --pin-harness
- #358 T3 -- durable per-provider token reservation ledger wired into delegation admission, settlement and reroute
- #358 T2 -- pure capacity allocator, frozen capacity snapshot, adaptive delegation routing
- #358 T1 -- fallback scheduling config keys (adaptive_delegation, auto_orchestrator_rollover, rollover headroom/cooldown, per-harness limits)

### Fixes

- #358 review round 1 -- fence successors across swaps, close open rollovers before manual handover, move reservations across providers, atomic reserve_within, degraded config denies orchestrator writes, reactive rollover waits for idle

### Documentation

- #358 allocator, reservations, seat + rollover, pool view, write posture, never-refuse spawns; bump to 3.21.0

## v3.20.0 (2026-09-04)

### Features

- wire quota, workflow-gate/verification-failure and dashboard quiescence into the attention model (#349)
- composed session attention model, explain-status and wait verbs (#349)
- completion judge for objective-driven loops -- gates first, cheap-model verdict second, blocked/wait outcomes (#314)
- release-matched operator skill (`zirv --skill`) and generated command schema (`zirv commands --json`) (#355)
- durable task cards with claim/heartbeat/TTL, dependency gating, swarm helper and `agent --task` (#317)
- proof-required worktree prune, untracked archive, dead-owner GC, `zirv ctx worktree` verbs (#319)

### Fixes

- hold the task lock across read-decide-append, refuse impossible card moves, classify `zirv report` as mutating

### Documentation

- batch 6 -- #319 worktree prune, #317 task cards, #314 completion judge, #349 attention model, #355 operator skill + command schema

### Chores

- integrate batch 6 -- classify the new ctx verbs in the command schema and skill; bump to 3.20.0

## v3.19.0 (2026-09-04)

### Fixes

- address release integration review findings
- exempt Claude harness home from repo write guard (#346)
- show the codex usage reading, log observed_at on reroutes, document --force as the reroute opt-out, pick the worker-default substitute model (#335)
- classify only path-bearing output redirections as seat writes and exempt native subagents (#345, #346)
- confirm usage-limit text against the provider's structured reading before any park or reroute (#340)
- make per-tree exclusivity the only default writer gate; max_writers 0 lifts the machine-wide cap (#338)

### Chores

- finalize 3.18.0 release integration

## v3.18.0 (2026-09-04)

### Features

- zirv ctx search, zero-model recall over transcripts, handoffs, work artifacts and mail (#315)
- window attribution, status --breakdown, reclaim-gated compact advisory (#312)
- render the stall banner and restart-chain counts (#310)
- delegation envelopes that may only narrow, enforced in the safety hook (#262)
- progress-based liveness, stalled banner, restart-chain breaker, failure classes (#310)
- zirv ctx snapshot and zirv report bug --snapshot, redacted capped state summary (#320)

### Fixes

- compact_advisory keys are narrow-only, a repo may only quieten the advisory (#312)

### Documentation

- batch 5 -- #310 stall/chain, #315 search, #312 breakdown + advisory, #320 snapshot, #262 envelopes
- trust-boundary row for search.max_output_bytes (#315)
- trust-boundary rows for the #262 worker keys
- trust-boundary rows for the #310 supervise keys

### Chores

- rustfmt score.rs (#312)
- bump version to 3.17.0 for harness batch 5

## v3.17.0 (2026-09-04)

### Features

- add the operator-owned global memory scope (#336)
- deny orchestrator shell writes to the repo; refuse same-harness zirv agent (#328, #334)
- deny repository Edit/Write from an orchestrator seat (#334)
- the orchestrator seat never implements; same-harness delegation is native (#328, #334)
- seat-role env marker, orchestrator block log and status line (#328, #334)

### Fixes

- find git's real subcommand behind global options; exempt only diff-producing pipe upstreams (review round 2)
- refresh codex usage before routing and never hard-block a credits-covered window (#337)
- close the git apply/patch and sibling-checkout gaps; never reroute onto the seat's own harness (review round 1)
- judge an orchestrator write by the target's own repository (review round 1)

## v3.16.0 (2026-09-04)

### Features

- zirv agent --result-schema/--result-kind (issue #318)
- post-edit diagnostics channel for the Stop hook (#308 stage 1)
- two additive loop breakers for the PreToolUse hook (#313)
- state the same-harness routing rule in the claude orchestrator layer and hint when zirv agent targets the running harness (#328)

### Fixes

- anchor the denial breaker's log window on today and yesterday, not the newest files (#313, codex review round 1)
- lock the baseline only when one exists, so untouched repositories gain no lock file (#302)
- the Stop hook's cargo check uses its own target dir under the state dir (#308)
- the identical-command guard reads only the transcript tail (#313)
- hold one per-repo lock across baseline streak updates and prune (#302); point the narrow escape-safe doc comment at the #222 acceptor (#331)

### Documentation

- release 3.16.0 harness batch 4 -- #328 routing rule, #302 baseline lock, #308 diagnostics, #318 result schema

### Other

- release: bump version to 3.16.0

## v3.15.1 (2026-09-04)

### Fixes

- strip the Windows verbatim prefix from worktree and sibling grants

### Chores

- run the grant_path test on every platform so the helper is not dead in Linux test builds

## v3.15.0 (2026-09-03)

### Features

- /add-dir hint for an outside --workdir; zirv test/verify --dry-run are escape-safe (#307)
- session/repo-scoped audit with Read/Edit prompt families from the permission record (#321 #307 #320)
- verify-on-stop nudge names the stale gate command (#309)

### Fixes

- attribute nested subagent transcripts to their project; resolve a relative --repo against the cwd (codex review round 1)
- harden push --mirror/--prune and checkout -f/-B; allow mixed confined-write + read-only escape retries (#327 #321)
- a markdown heading inside a body no longer truncates the stored payload (#326)

### Documentation

- 3.14.0 harness batch 3 -- mail parser, push/checkout hardening, verify-on-stop, scoped permission audit, --dry-run escape and /add-dir hint

### Other

- release: bump version to 3.15.0 (3.14.0 shipped from #330)
- release: bump version to 3.14.0

## v3.14.0 (2026-09-03)

### Features

- sibling checkouts are writable; the subprocess env scrub is operator opt-in (#329)

### Fixes

- harden #329 sibling discovery and forge delete classifier (review round 1)
- permissions propose follows the running harness too (#329)
- fewer permission prompts for cross-repo work (#329)

### Documentation

- #329 prompt-free posture -- sibling grants, scrub opt-in, glab parity, agent default, review-round hardening

## v3.13.0 (2026-09-03)

### Fixes

- prompt-free posture round 2 - only truly harmful commands ask (#306 #316 #321 #307)

## v3.12.0 (2026-09-03)

### Fixes

- worktree ownership travels on the spawn request; guard leaves an unconfirmed dashboard spawn alone
- dot-only and parent-relative clean operands are not concrete paths
- tree claim follows the child pid; reclaim --worktree on every exit path
- concrete-path git clean, worktree reclamation, atomic tree claim, strict --since
- coordinator panes never take the tree writer permit (#267, #264)

### Chores

- plan execution ledger for 3.12.0
- bump version to 3.12.0; workflow artifacts for the second harness batch

### Other

- merge: vault pages for 3.12.0
- merge: track B -- cost ledger, zirv ctx spend, dashboard aggregate row (#264)
- merge: track F -- narrow the built-in VCS classifier to agent-scoped local git work (#306)
- merge: track C -- per-turn latency and TTFT speed signals (#293)
- merge: track E -- prompt-prefix stability harness (#299)
- merge: track A -- writer permits and one writer per tree (#267)
- merge: track D -- zirv context lint (#275)

## v3.11.0 (2026-09-02)

### Features

- durable objective layer with soft token budget and graceful wrap-up (#285)
- iterative v3 distillation with constraints, decisions, blocked and read-vs-modified (#280)
- host-verified working-set manifest and crash-interruption witness (#281)
- reserve a per-child token allocation at admission (#301)
- skip re-verifying an unchanged worktree after a failed attempt (#287)

### Fixes

- loop rolls cycle spend into the objective; resume dry run keeps the crash witness

### Documentation

- add pace.run_budget_tokens to the trust-boundary table (#285)

### Chores

- workflow review state for release 3.11.0
- workflow artifacts for release 3.11.0
- bump version to 3.11.0

### Other

- docs+fix: vault pages for 3.11.0; idempotent in-flight stamp; symlink test setup

## v3.10.0 (2026-09-02)

### Features

- proportionality-first wrapper -- engineering standard v3, meta-harness v15 (3.9.0) (#261)

## v3.9.0 (2026-09-02)

### Other

- release: 3.9.0 - close #268 #282 #283 #286 #298 (top-5 batch) (#304)

## v3.8.0 (2026-09-01)

### Other

- release: 3.8.0 - close #251 #252 #253 #255 (bug batch, two tracks) (#259)

## v3.7.0 (2026-09-01)

### Features

- prompt-free default posture (#222) - v3.6.0 (#258)

## v3.6.0 (2026-09-01)

### Features

- steering-grade parent mail (#249) + --workdir dispatch surfacing (#250) - v3.6.0 (#256)

## v3.5.0 (2026-09-01)

### Other

- release: 3.5.0 - close #222 #230 #235 #236 #241 #242 #243 #244 #245 (two-track issue batch) (#254)

## v3.4.0 (2026-09-01)

### Features

- waiver-aware review evidence (#238) + zirv ctx status --diff (#246) - v3.4.0 (#248)

## v3.3.0 (2026-09-01)

### Features

- steady-state token reductions + Ruflo evaluation (closes #225, #240) - v3.3.0 (#247)

## v3.2.0 (2026-08-31)

### Other

- release: 3.2.0 - workflow adoption detect/nudge/enforce (#223) + steady-state token usage reductions (#225) (#239)

## v3.1.0 (2026-08-31)

### Other

- release: 3.1.0 - bug batch #227 #228 #229 #232 #233 + common.md budget fix (#237)

## v3.0.1 (2026-08-31)

### Fixes

- bug batch - directed mail delivery (#226), safe auto-allow for zirv built-ins (#224) (#234)

## v3.0.0 (2026-08-31)

### Other

- release: 3.0.0 — fix #220 #219 #206 #214 and move scripts to .zirv/commands/ (#212) (#231)

## v2.39.2 (2026-08-31)

### Fixes

- bug batch - codex argv overflow (#213), workflow gate baseline (#215), budget exit-code clobber (#203), adopt-test flake (#218) (#221)

## v2.39.1 (2026-08-30)

### Features

- unify install docs and fix the Linux install story (#210) (#217)

## v2.39.0 (2026-08-30)

### Features

- dash TUI v3 — mock parity, restored rot/usage, workflow-step footer (#209) (#216)

## v2.38.1 (2026-08-30)

### Documentation

- refresh README to the v2.38 feature set (#198 part 2) (#211)

## v2.38.0 (2026-08-30)

### Other

- release: TUI design system and redesign, orchestrator design/lifecycle gates (v2.38.0) (#207)

## v2.37.0 (2026-08-30)

### Other

- release: AI-native SDLC lifecycle (#187) (#200)

## v2.36.0 (2026-08-29)

### Features

- surface fallback policy and headroom in status
- hand over blocked sessions across harnesses
- prevent fallback ping-pong across exhausted harnesses
- steer new delegations across harnesses
- register cross-harness fallback module
- add cross-harness routing selector
- map equivalent model tiers across harnesses
- expose pacing headroom for harness routing
- add trusted cross-harness fallback policy

### Fixes

- correct fallback headroom helper clock
- refuse unverified cross-harness quality guesses
- preserve fallback budget enforceability

### Documentation

- journal cross-harness fallback implementation
- record cross-harness fallback decision
- add cross-harness fallback subsystem overview
- record fallback config trust boundary
- document cross-harness supervisor continuation
- document cross-harness supervisor continuation
- document cross-harness pacing headroom

### Chores

- apply final rustfmt fallback layout
- format collapsed fallback route
- use fallback route request
- satisfy clippy for fallback routing
- simplify fallback routing API for clippy
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- apply rustfmt to fallback implementation
- pin blocked-session cross-harness continuation
- isolate legacy limit-park regression from fallback
- cover equivalent cross-harness model tiers
- cover trusted fallback configuration
- sync lockfile version to 2.36.0
- bump version to 2.36.0

## v2.35.0 (2026-08-28)

### Features

- approved-prompt review and safe-list proposals (#178)
- complete reliable delivery envelopes (#177)
- file GitHub issues from the CLI (#176)

### Fixes

- gate glab api like gh api (#178)
- no re-commenting unchanged proposals, add exclusion guidance (#178)
- close three review findings on delivery envelopes (#177)
- keep shipped common context within budget (#176)

### Documentation

- tick final closeout item
- release 2.35.0 documentation pass
- close out 2.35.0 ledger and regenerate managed context
- establish release 2.35.0 progress ledger

### Chores

- repair WIP checkpoint tree

### Other

- wip(mail): checkpoint reliable delivery work (#177)

## v2.34.0 (2026-08-28)

### Features

- per-workflow ReviewRun breakdown and defect-rate in workflow stats

### Fixes

- re-stamp start_time on pid repoint, widen tolerance
- restore panes on the same launch-mode terms they had at spawn (issue #160 review round)
- disambiguate a recycled pid by process start time
- pin restored dashboard panes to the interactive launch mode (issue #160 finding 1)

### Documentation

- state the epoch-boundary caveat concretely (review finding)
- measure real pre/post-epoch token cost from machine logs

### Chores

- run CI only as a PR merge gate; trigger CD directly on the merge push
- bump version to 2.33.2
- bump version to 2.33.1
- regression test for opaque commit messages with path-like text (issue #160 finding 3)
- record the relative-path find-scan ruling (issue #160 finding 2)

## v2.33.0 (2026-08-28)

### Features

- size delegation - native subagents by default, sub-orchestrators for scoped areas (#175)
- bind sub-orchestrators to their work group by lineage (#170)
- persist the role a pane/session was spawned with (#169)
- give codex seats an orchestrator-conventions layer (#167)
- add kill verb, stale-session reaping, dead status (#166)

### Fixes

- stop role gate tests from probing for installed agent binaries
- wait for the fixture to consume its mode before nudging in the park-mail test
- wait for the outgoing child's turn before nudging in the budget-accumulation test
- fix Windows-target clippy dead-code and compile error
- never signal a pid the OS recycled away from a session
- keep a restored pane's role and work group
- never leave a minted work group behind a refused delegation
- export the work-group binding to a headless delegation's child
- claim and close a dash-spawned coordinator's work group
- read a requester's recorded role out of the session registry
- derive a spawn request's requester from its intake channel
- route codex orchestrator layer through native subagents first (#167)
- accumulate worker budget spend across restarts (#169)

### Documentation

- document intake trust boundary and a bounded discard race

### Chores

- bump version to 2.33.0

## v2.32.0 (2026-08-28)

### Features

- surface a self-healed attestation in explain text and hook reason
- allow-list zirv's own state dirs for sandboxed writes, not just mail
- allow compounds whose writes are confined to the session scratchpad
- classify a leading cd <known-root> prefix by the command after it
- self-heal an invalid attestation snapshot instead of ask/deny-everything
- always allow zirv ctx on the sandbox retry path
- allow read-only gh/glab/git/curl/wget/kubectl on sandbox retry
- add --allow-sensitive escape hatch to zirv memory remember --shared
- add --repo to zirv ctx forget, targeting the shared memory bank
- merge the local and repo memory banks in zirv ctx recall, labeling provenance
- refuse credential-shaped shared memory writes unless --allow-sensitive
- add --repo to zirv ctx remember, writing/verifying in the shared bank
- gate new delegated work on quota pressure, never rotation
- spawn-request lineage, delegation depth cap, and worker budgets
- render the work-group tree with per-child token spend in status
- scale rotation thresholds to the model's real context window
- budget heavy OPERATIONS with permits instead of counting idle sessions
- budget heavy OPERATIONS with permits instead of counting idle sessions
- add PromptRole::SubOrchestrator with a trimmed coordination layer
- let an adapter report its model's context window as a capability
- make an active workflow review gate the single review source of truth
- WorkGroup state and zirv ctx group create|status|close

### Fixes

- scan bundled POSIX short options in is_curl_or_wget_get_only
- reject a .. traversal component in target_is_confined
- kubectl get/describe reject secrets, config view/get/describe reject --raw
- confine attached/glued curl output forms, disqualify -K/--config
- require a separator boundary in target_is_confined
- narrow is_zirv_ctx_escape_safe to an explicit non-subprocess verb allow-list
- run the credential guard before truncation on the harvest path too
- cap oversized shared memory bodies like the private bank
- widen the shared memory credential guard to key/tags/paths
- gate the exactly-one-admission spawn test to windows like its shim siblings
- widen the nudge-cap test's second wait past taskkill's real cost
- harden permit slot claims against sweep/crash races
- roll back work-group admission on a post-admit spawn failure
- enforce work-group child_limit and thread work_group_id into completion logs
- resolve the live model into rot's token-gate capabilities
- refuse --max-tool-calls for the codex adapter instead of silently ignoring it
- catch an over-budget final transcript on a clean child exit
- never let a file-dropped spawn request force the hard pace refusal
- refuse a coordinator spawn from unverified request lineage
- track the spawned heavy child's own pid on its permit
- fall back to default permit policy on a config load error
- warn loudly when a heavy command proceeds without a permit
- make heavy-operation permit acquisition atomic across processes
- repo layer may only add heavy_command_patterns, never replace
- drop stale max_heavy_workers reference from merged depth-cap test

### Documentation

- document issue #168's retry-path carve-outs, cd classification, and self-heal
- add issue #168 permission-noise reduction implementation plan
- vault-keeper pass for repo-portable memories (issue #172)
- the truncation-can't-dodge-the-guard claim now holds for harvest too
- document the widened credential guard, --allow-sensitive on zirv memory, and shared-body truncation (issue #172 cross-review)
- scope RememberArgs::repo's gating doc comment to the store path
- document repo-portable memories and its secrets guard (issue #172)
- add repo-portable memories implementation plan (issue #172)
- vault-keeper pass for PR #171 (epic #155 phases 4-6 + review round)
- define the token-cost measurement procedure and record what data exists

### Chores

- scope the sandboxed allowWrite list back to mail-only
- add the issue #168 regression corpus across both modes and both sandbox flags
- regression-lock that read-only find/locate/rg never hard-deny
- extract evaluate_candidate_outcome from evaluate_candidates' fold
- e2e-cover the harvest skip-and-log path with a credential line
- centralize scope-of-bool mapping and scoped-json-entry struct
- cargo fmt the heavy_command_patterns lift
- set release version to 2.32.0

## v2.31.0 (2026-08-27)

### Features

- add zirv ctx usage --sessions with per-session raw token classes
- stamp the canonical-content hash into generated harness files
- record what every delegated worker actually cost
- end the review loop when a round yields no new findings
- record cache classes, sidechain spend and session lineage on telemetry
- record the four raw token classes instead of pre-summing them
- report a truncated canonical context layer instead of losing it silently

### Fixes

- add missing CompileArgs.escape field in merged test
- dedupe proof is byte-exact against a fresh render, not a header claim
- normalize find paths to close root-wide-scan spelling bypasses
- close find root-wide-scan escape bypass via leading flags and substitution
- correct cache-hit ratio formula, include cache-creation in delegation detail
- pin agent_bin in the forged-spawn regression test
- sandbox-escape allowlist and interactive-mode pinning end Claude approval hell (#147)
- stop toml_quoted_string tripping the cmd-shim reparse guard on Windows
- fix codex approval-posture review majors -- network ask-narrowing, spurious deny row, attached -c form
- codex approval-hell fixes -- config-override pinning, writable roots, network knob

### Performance

- skip canonical injection the harness already read natively
- re-review the delta since the last reviewed sha
- compose one deduped memory layer at the cacheable tail (v8)

### Documentation

- document Phase 3's native-content dedupe
- document phase 2 raw token telemetry and delegation lineage
- commit the issue #155 token-cost spec and phased implementation plan
- correct input_tokens semantics comment to the combined meaning
- correct layer-order doc comments to the v8 shape
- tighten canonical common.md inside the 4096-byte budget

### Chores

- bump version to 2.36.0 for the phase 4 release
- bump to 2.34.0 and record the telemetry shape change
- reuse last_model_flag for the delegation record's model field
- satisfy fmt and clippy on the flags_pin_policy attached-form check
- pin package()'s intact-chain delta wiring end-to-end
- bump to 2.33.0 and record the phase 1 prompt-shape change
- rustfmt the truncation decision detail

## v2.30.1 (2026-08-26)

### Fixes

- EPERM-blind pid liveness, dash discovery fallback, send diagnostics (#151)

## v2.30.0 (2026-08-26)

### Features

- heavy-worker budget and permissions compile (#142)

## v2.29.3 (2026-08-26)

### Fixes

- backslash+Enter inserts a newline in all dash composers (#150)

## v2.29.2 (2026-08-26)

### Fixes

- keep codex's -c flag intact and refuse dead dashboard dirs on agent join (#148)

## v2.29.1 (2026-08-26)

### Fixes

- codex exec approval probe, opaque commit messages, stale-snapshot UX (#140)

## v2.29.0 (2026-08-25)

### Features

- transcript-backed permission audit for codex and claude (#138)

## v2.28.1 (2026-08-25)

### Fixes

- split Pane::spawn cwd/repo and harden git-common-dir env (#119)
- accept linked worktrees of the dashboard repo as pane spawns (#119)

### Documentation

- document worktree-sibling pane spawn acceptance (issue #119)

### Chores

- fmt Pane::spawn call sites and allow its 8-arg signature

## v2.28.0 (2026-08-25)

### Features

- add managed profile migration

### Fixes

- publish current branch safely

## v2.27.0 (2026-08-25)

### Fixes

- adapter-aware injection submit, dash newline input, bounded read_until (#118)

## v2.26.1 (2026-08-25)

### Features

- harden cross-platform permission decisions
- attest sandboxed launch guards
- explain a verdict per launch mode and re-scope the dontAsk fall-through
- report the interactive and headless postures honestly per adapter
- use codex's low-noise on-request approval for interactive launches
- apply the SQL classifier in evaluate behind [safety] sql
- add a pure read-only SQL statement classifier
- never prompt for a command zirv has never seen on an interactive launch
- narrow the built-in ask set to genuinely dangerous families

### Fixes

- repair merge-orphaned HandoverRequest initializer and clippy question-mark lint
- fail safe on SQL escapes and dollar-quoting
- read the real verb past kubectl and helm global flags
- remove code-execution primitives from the find-exec allowlist
- detect shells behind wrapper programs in a pipeline
- thread the real headless signal into swap/spawn launches (finding 10)
- use real interactivity for compile/policy launch mode (finding 5)
- recognize this PR's own new pin flags (finding 14)
- close real unprompted-danger bypasses (findings 1-4,6-9,11,12)
- analyze SQL in every executable segment
- address fmt and clippy findings on the permissions split

### Documentation

- document two defense-in-depth residuals (findings 13, 15)
- record v2.27.0 launch guard hardening
- record final permission verification residuals
- document the never-prompt interactive posture and the SQL classifier

### Chores

- bump to 2.26.1
- corpus assertions for the four adversarial re-review bypasses
- bump to 2.26.0
- bump version to 2.26.0
- pin the no-endless-prompts requirement as an acceptance corpus
- thread LaunchMode through the launch seam

## v2.25.2 (2026-08-25)

### Features

- log an omitted report-back and remind workers to send theirs

### Fixes

- revert the deferred submit; keep it where the paste-fold actually bites
- drain the pending submit before anything that can block on stdout
- persist report-back state across restore; drain submits; share predicate
- defer /compact and mail-advisory submission the same way
- make visible pane injection a deferred two-phase submit
- split visible pane injection into two writes with a settle gap

### Documentation

- reflect PR #116's deferred-submit review round
- bump Technology Stack's version fields to 2.25.2
- document v2.25.2's two-phase injection and report-back reminder

### Chores

- bump version to 2.25.2

## v2.25.1 (2026-08-24)

### Fixes

- address PR #113 review findings 1-6
- exempt the --help capability probe in fake-codex-agent.sh
- reinstate the DASH_REQUESTS_ENV scrub and bound wrap's child.wait()
- apply the drain_to_eof fix and make exec's nudge-family give-ups loud
- close the tap-vs-child-exit race with a bounded EOF drain
- isolate real-$HOME reads and make the dash-requests guard injectable

### Performance

- isolate the load-sensitive exec nudge-restart family under nextest
- use finish_shutdown for dash test teardown instead of shutdown
- zero the pacing blind-delay in agent.rs and agent_command.rs tests

### Documentation

- document PR #113's nextest switch and supervise final-drain fix
- pin the real root cause of a_post_nudge_park's residual flake
- record two flaky-test diagnoses in-repo instead of only in the review report

### Chores

- bump version to 2.25.1
- flatten context_cli::repo()'s return tuple
- use VarGuard consistently in agent_command.rs
- run nextest with --no-fail-fast and pin its version
- switch to cargo-nextest as the fast default test loop

## v2.25.0 (2026-08-24)

### Features

- add guided first-run setup wizard for zirv and zirv chat

### Fixes

- address round-2 re-review findings (N1-N3)
- address review round 1 on the first-run wizard
- drop needless return flagged by clippy on macos

### Documentation

- refresh version references after pre-push hook flag
- document the guided first-run setup wizard (v2.25.0)

## v2.24.0 (2026-08-24)

### Features

- migrate the repo's agent context to zirv-managed layers
- make the shipped dontAsk posture usable -- whole toolchain families, harness dirs, scratchpad, WebFetch

### Fixes

- isolate the PTY test child from the checkout's own .zirv context layers
- exclude zirv-managed renders from the layer-duplicate analysis
- close argument-reordering and sibling-utility bypasses in the shipped deny list
- stop flagging prose basenames, ~-paths and placeholders as missing paths
- resolve hook binaries with PATHEXT before calling them missing
- match a trailing ' *' pattern against its bare prefix, mirroring claude semantics
- exclude zirv-managed native files from the drift duplicate analysis
- readable keys and sentence-boundary bodies for vault-extracted entries
- sweep mail addressed to a session that no longer exists
- sweep orphaned turn-signal endpoints that no live session owns
- strip the Windows verbatim prefix from user-facing paths
- let a hook "ask" fall through under dontAsk instead of denying pre-approved commands
- allow zirv's own commands and cargo fmt/clippy in the shipped posture

### Documentation

- record the optimize static-check accuracy fixes in Utilities.md (#108-#110)
- extend the journal entry to the review-round fixes (#108-#111); drop a redundant memory entry
- commit the claude-layer test-baseline refresh missed by the case-insensitive add
- refresh the Windows test baseline in the claude context layer and regenerate CLAUDE.md
- record the production-readiness pass and zirv-setup migration (issues #98-#106)
- name zirv and cargo fmt/clippy in the shipped-posture allow summary (#98)

## v2.23.0 (2026-08-23)

### Features

- close issues #83-#95, command safety policy, handover, non-fatal ctx.toml

### Fixes

- set truncate on the fan-out read-marker open (clippy on Linux)

### Chores

- assert the codex reviewer pin as an invariant, not one machine's argv

## v2.22.0 (2026-08-23)

### Fixes

- harness parity, pacing gate coverage, dashboard selection, setup restore

### Chores

- opt PTY tests out of the pacing gate and sandbox posture

## v2.21.0 (2026-08-22)

### Features

- finish artifact routing and usage telemetry
- enforce capabilities and bounded reviews
- add zirv context status budget and usage reporting
- add zirv context sync for CLAUDE.md/AGENTS.md compatibility
- compile one deterministic session context for every launch path
- add zirv memory optimize with staleness and consolidation
- harvest durable shared memory at session end

### Fixes

- complete compiled context across relaunches
- report and inject retrieved memory
- enforce context.max_harness_roster_bytes at compose time
- route resume's launch through the context compiler
- align harvest and optimize with setup bootstrap
- gate the clean-exit harvest on shared_enabled before spawning
- restore N4 -- a harvest must never overwrite an explicit entry

### Documentation

- document completed review artifact and telemetry flows
- restore full subsystem references

### Chores

- wait for restart decision log
- use harvested entries for consolidation
- align acceptance tests with supported adapters
- make fake agent portable on Windows
- remove superseded context compiler
- bump version to 2.21.0
- format context status assertions

## v2.20.0 (2026-08-22)

### Features

- add guided setup and harness migration

### Fixes

- model dashboard prompt fallback per launch

### Chores

- bump version to 2.20.0

## v2.19.0 (2026-08-22)

### Features

- raise autonomous design quality ceiling
- add parity benchmarks and provenance (#77)
- enforce fresh frontend evidence (#76)
- automate render and visual QA evidence (#75)
- add offline quality detector (#74)
- add autonomous frontend phase skills (#73)
- enforce a frontend craft floor (#72)
- select frontend profile automatically (#71)
- add zero-touch design profiles (#70)

### Fixes

- enforce autonomous quality evidence

## v2.18.0 (2026-08-21)

### Documentation

- record the memory/context/workflow rework and merge train

## v2.17.0 (2026-08-21)

### Features

- gate repository-supplied checks, skills and telemetry on operator config
- add provider-neutral development workflows

### Fixes

- a declared scope cannot talk complexity down either
- keep the reviewer relay alive and widen the secret denylist
- fail the repo-input gates closed, and stop the forged summary
- give one repository one state slug
- never let the artifact server hang or wedge the run
- measure risk from the tree, and harden artifacts
- keep review evidence honest and the reviewer read-only
- satisfy Windows target lint
- satisfy strict clippy checks
- keep design approval for high risk
- normalize reserved command dispatch
- bound review inputs and normalize formatting
- require fresh independent review evidence
- harden evidence and trust boundaries
- satisfy cross-platform build checks

### Documentation

- record the gate posture and the verifier round
- match the post-review-fix reality
- document lifecycle commands and architecture

## v2.16.0 (2026-08-21)

### Features

- state zirv's permissions policy once and map it per harness

### Fixes

- remove the looser enforcement predicate, note the sandbox flag conflict
- report only real enforcement in per-harness policy support

### Documentation

- cross-reference policy and canonical context, note the #44 coupling

### Chores

- bump version to 2.16.0 for the policy release

## v2.15.0 (2026-08-21)

### Features

- detect duplicate and contradictory instructions (issue #42)
- add canonical .zirv/context/ instruction layer
- ingest CLAUDE.md/AGENTS.md and harness-native settings

### Fixes

- scope canonical deletion exclusion to cross-surface duplicates
- pick redundancy deletion target by layer semantics
- milestone review fixes for canonical layer + drift detection
- close for_path's fail-open default for unclassifiable paths
- stop nested instruction discovery from starving settings surfaces
- close the repo-to-operator trust promotion in ContextSurface

### Chores

- bump version to 2.15.0 for the context release
- cover drift near-duplicate truncation cap
- introduce generic context-surface model

## v2.14.0 (2026-08-21)

### Features

- add deterministic context-aware retrieval engine
- merge core memory layer with budgeted, labeled injection
- add top-level zirv memory command family
- add extended entry schema and a key-addressed shared store
- introduce shared and private memory scopes

### Fixes

- warn on a disabled `zirv memory list`, document paths' inert state
- suppress shared-key shadowing case-insensitively, drop forgeries
- bump DEFAULT_PROMPT_VERSION to v6 for the memory shape change
- make memory.enabled a master switch, fix status/remember gaps
- drop shared entries shadowing a private key, close the block
- floor retrieval relevance on base score, not final score
- verify_scoped gets key agreement and stamps Verified in place
- refuse symlinked or key-mismatched canonical shared files
- close header-injection gap, scope collisions to canonical file
- keep write_atomic clean under Windows clippy, strengthen its test

### Documentation

- reunite select_memory_within_cap's doc with its function
- fix compose_launch_prompt doc-comment misattribution
- scope retrieval budgets to recall until #44, fix stale docs
- document the zirv memory command family
- document rounds 2-3's read/write contract, rewrap ragged line
- reword remaining seed-scope wording (round-1 finding 5 leftovers)
- fix wording that read as contradicting the shared scope's design
- close trust-boundary table drift and document the shared store
- fix REPO_FORBIDDEN drift and add shared-scope trust warnings
- document MemoryScope and memory.shared_enabled

### Chores

- bump version to 2.14.0 for the memory release
- cover launch-seam core injection under core_max_bytes
- tighten the trust-boundary doc-drift needle to the row shape
- assert every REPO_FORBIDDEN key has a trust-boundary doc row

## v2.13.0 (2026-08-19)

### Features

- drag-select with clipboard copy, shift/alt+enter newline, directed worker mail
- adaptive input poll and a Ctrl+A ? help overlay

### Chores

- untrack .superpowers session scratch and gitignore it

## v2.12.0 (2026-08-19)

### Features

- teach per-delegation model choice and honour a lone pin in a pane
- role-gated worker prompt and a worker-scoped user layer
- live inter-session messaging
- harden injected orchestrator conventions and add per-agent capacity marker
- default delegated workers to a cheap model and add a PreToolUse seat guard

### Fixes

- validate a spawn request's model before it reaches a pane's argv
- resume is an interactive session, not a delegated worker
- the bare wrap verb's seat is its own argv, never chat.model
- commit a mail advisory as announced only when the announcement actually surfaced
- stamp the local-input clock before the injection write
- signal-less pane quiescence measures from the latest of child output and local input
- recognise codex short -m model-flag forms in seat export and worker pinning
- pretool guard fails open on payloads that are not real dispatches
- seat guard follows the effective launch model and codex -m pins the worker model

### Documentation

- correct the pty-test count and record two skip-list traps
- record the A/B evidence behind the exec nudge timeouts
- correct the pty-test count and the two stale layer lists
- put the adapter-layer splice notes on the function they describe
- record the role-gated worker prompt and the test-suite gotchas
- align nudge advisory doc comments with the live-delivery contract
- document worker model defaults, seat guard, capacity marker, and prompt v5

### Chores

- bypass the wedged azure apt mirror for the mingw install
- bound the mingw install and the test job so a wedged mirror fails fast
- route the final full-diff review to a pinned reviewer subagent
- pin the mail-advisory test's phase boundary instead of draining it
- drain the stub's echo of the injected advisory between phases

## v2.11.0 (2026-08-18)

### Features

- per-agent code-review model config injected into the harness roster

### Fixes

- keep the review-roster line honest at the floor tier and case-insensitive seats

### Documentation

- document per-agent review-model config

## v2.10.0 (2026-08-18)

### Features

- show both usage windows, hide readings past their reset

### Fixes

- treat any dropped window slot as staleness in freshest_available_observation
- de-flake status test, tighten window::available, and unstick refresh gates at reset boundaries

### Documentation

- document the two-window usage display and staleness fixes

## v2.9.0 (2026-08-17)

### Features

- exhaustive .zirv/ctx.toml and .settings.toml reference configs with parse test
- session conventions v2 - verify-once and scope discipline, delivered to codex workers too
- per-harness usage in dashboard header, codex-aware status bar
- gate refreshes usage sources and honors use_credits
- active usage-poll fallback behind the passive collector
- pace-to-reset Slow verdict and use_credits gate skip
- codex passive usage collector from session rollouts
- parse codex rollout rate-limit snapshots and RFC 3339 timestamps
- pace config gains soft_percent, poll keys and use_credits

### Fixes

- repo config files are uncomment-to-override so they never clobber operator globals
- bound rollout timestamps, reuse the poll agent, restore the tee hint
- pace gate honors estimator-only pacing, latched slow deadlines, and post-reset readings
- pace.enabled gates the usage verb's active poll; record the silent-poll-failure deviation
- redirect home in the no-subcommand usage test and correct stale poll.rs wiring comments
- make the stale-refresh test assert the fresher scan actually wins
- add future-skew guard, timestamp-based snapshot selection, and update stale comments
- saturate window_minutes conversion against untrusted rollout JSON

### Documentation

- soft_percent is deliberately not repo-forbidden; record keychain/API-key poll inertness
- conventions v2 in Utilities.md prompt-layer table
- usage monitoring, use_credits gating, pace-to-reset throttle
- for_provider doc comment reflects its wired callers
- Task 9 — session conventions v2, verify-once and scope discipline
- codex poller ships best-effort even though unverifiable
- implementation plan for usage monitoring and pace-to-reset throttle
- usage monitoring, use-credits gating, pace-to-reset throttle

### Chores

- install mingw-w64 for the Windows-target clippy pass (ring cross-compile)
- fold the offset branch into the question-mark operator for Linux clippy
- fix two Linux-only failures masked by the Windows failure family
- bump version to 2.9.0
- pin the conventions/mail gate asymmetry under --simple
- merge the WaitUntil/Slow safety-cap match arms

## v2.8.0 (2026-08-16)

### Features

- derived harness roster layer and bounded cross-harness review policy in the orchestrator prompt

### Fixes

- close lifecycle review findings (unix lint, roster fail-safe, restart pid window)
- reap child process trees on every teardown path
- match the meta-harness layer header, not its bare name, in the worker-session guard
- close review findings on the harness roster and sidebar ownership
- scope the panes sidebar to sessions owned by this dashboard
- only release from main's own CI runs

### Documentation

- reflect the 2.8.0 version in Technology Stack
- document the process-tree lifecycle layers and their residuals
- bring Utilities.md's prompt.rs coverage up to the v5 compose shape
- document the harness roster, review policy, and sidebar ownership scoping

### Chores

- require every PR to bump Cargo.toml above its base branch
- bump version to 2.8.0 for the harness roster release

## v2.7.0 (2026-08-16)

### Features

- support codex out of the box, with an honestly degraded surface
- drop usage from the header, keep the rot score
- forward the wheel to the child, and show per-instance stats
- per-provider usage and a cheap per-session rot score
- give panes real scrollback, and instrument the input path
- dashboard roster — quit captures sessions, next launch offers restore
- zirv ctx agent joins the dashboard as a pane when one is running
- dashboard spawn-request channel with capability-token directory
- idle-gated visible nudge and mail injection for attached panes
- mailbox and memory-bank overlays driven by the same code as the CLI verbs
- dashboard sidebar shows every registered session; header carries live stats
- zirv chat opens the dashboard when the terminal can carry it
- dashboard event loop, prefix keys, zoom, quit confirm
- dashboard pure renderers (header, sidebar, grid, overlays)
- dashboard pane -- supervised ConPTY child behind a vt100 screen
- dash and chat config sections, Verb::Dash, adapter model_args
- memory harvest, session surfacing, and coordination docs
- per-session mail, nudge verb, and memory prompt layer
- session registry and memory bank store
- zirv chat entry, TUI chrome, and supervision observability
- ctx chat, agent delegation, mail verbs, and mail delivery
- registry-driven default resolution, mail store, harness prompt layer
- add .zirv/.settings.toml agent enable/disable gate

### Fixes

- coerce the signal handler to a fn pointer before the sighandler_t cast
- make the 23 Linux-only wrap/exec/memory tests pass on CI
- make overlays opaque so a modal cannot hide behind pane output
- enable wheel-only mouse reporting without motion tracking
- render the cursor, fix key encoding, and stop starving the event loop
- kill the whole child tree on Windows and make state writes atomic
- close the help-probe RCE and the case-folded reserved-name bypass
- keep repo/untrusted content off the Windows cmd.exe-reparsed argv (system-prompt file form + headless stdin)
- prevent repo-config command injection via cmd.exe argv reparse (chat.model + shim-arg guard)
- round-7 review — nudge injectability gate, restore spawn-failure writeback, doc
- round-6 review — typing gates injection not display, honest report-back gating, deferred restores
- round-5 review — output-quiet idleness, worker report-back channel, honest empty exits
- round-4 review — stable nudge targets, honest dashboard identity and exits, idle debounce
- chat.model disclosure survives a repo-disabled banner
- mail trust — consume identity, recipient-owned pruning, header sanitization, advisory watermark
- round-3 review — restorable sessions, pane reaping, injection scrubbing, setup-abort cleanup
- round-2 review — model flag placement, live-pane cap, single-injection ticks, atomic spawn files
- close dashboard review findings — terminal restore, argv guard, orchestrator prompt, zoom, focus
- panic-safe test guards, pinned delivery addresses, visible degraded sessions
- close all seventeen coordination review findings
- console safety for nested and supervised sessions
- surface every session exit and harden mail delivery timing
- close review findings on chrome, mail trust, and routing
- close settings-gate review findings
- deliver doc-coverage advisory via documented hook schema

### Documentation

- record the dashboard scrolling, overlay and header round
- record round-9 review fixes across the vault
- cross-OS/terminal acceptance testing guide
- add dash module to the CLAUDE.md module map
- dashboard documentation sweep
- orchestrator model is fable per user decision
- spike GO verdict; fold in prefix-arrows, chat.model, repo config example
- dashboard implementation plan (13 tasks, spike-gated)
- zirv dashboard multiplexer design spec
- point Active Work at PR #20
- update Active Work for zirv-chat handoff
- update Active Work and Work Journal for session handoff
- add Obsidian knowledge vault and Claude Code vault wiring

### Chores

- bump version to 2.7.0 for the meta-harness release

### Other

- spike: vt100 fidelity probe for the dashboard (gate)

## v2.6.0 (2026-08-03)

### Features

- inject a Claude orchestrator prompt, fix the Windows wrap deadlock
- agent steps — run supervised ctx exec sessions from scripts
- script-runner UX (suggestions, create flags, rich --help, shadowing warnings, headless errors, README)

### Fixes

- close a handoff deadlock, a shortcuts hard-error, and two test leaks
- relaunch-proof cooldown, honest probe target, and review follow-ups
- exempt passthrough from the agent gate, close three leaks
- stop round-tripping the prompt through argv
- key the M7 help-probe cache per binary, not a joined string
- harden wrap/exec supervision (advise cooldown, M2, M5, M7, M8)
- optimize/hook adapter routing, report hygiene (M1,M4,M6,N3,N4), codex honesty
- pace breadcrumb, watcher mtime, future-timestamp guard

### Performance

- incremental transcript scoring with persisted checkpoints

### Documentation

- record the full-diff review findings and fix mapping

### Chores

- release 2.6.0

## v2.5.1 (2026-08-02)

### Fixes

- --help exits 0 on every ctx verb
- wrap no-supervise and untrusted commands no longer inject the system prompt

### Chores

- release 2.5.1

## v2.5.0 (2026-08-01)

### Features

- inject a consistent session prompt, with --simple to opt out
- adapter surface for per-run system-prompt injection
- layered session system prompt with a capped repo layer
- the stop hook queues an optimize recommendation on repeated failures
- zirv ctx optimize reports configuration findings with proposed diffs
- gather optimize evidence from transcripts and the decision log
- deterministic redundancy and dead-reference lints
- inventory the configuration surfaces that steer a session
- release 2.5.0 with zirv ctx documentation
- zirv ctx usage report and pacing documentation
- pace supervised runs against usage windows and park on limit hits
- deterministic usage pacing gate with layered data sources
- estimate usage windows by summing transcript token usage
- collect usage windows through a transparent statusline tee
- wrap degrades to pure passthrough on any supervision failure
- wrap restarts the TUI in place with a distilled handoff
- wrap advisory and verified compaction injection with cooldown
- wrap injection preconditions at turn boundary and user idle
- zirv ctx wrap transparent PTY passthrough
- raw mode guard and window size probing
- loop backoff, failure caps and on_failure hook
- zirv ctx loop runs a fresh headless session per cycle
- exec timeout kills and turn-signal accelerated scoring
- zirv ctx exec supervises headless runs with bounded restarts
- supervision primitives and a fake agent fixture
- zirv ctx status report
- zirv ctx resume launches a clean session from the latest handoff
- zirv ctx handoff verb with per-repo storage
- distill handoffs with a fresh cheap model call
- handoff type, markdown round-trip and structural fallback
- prompt, pre-compact and notify hook entrypoints
- non-blocking stop hook that scores and forwards turns
- unix socket turn signals
- zirv ctx score verb
- deterministic rot scoring with token gates and canary case parity
- rot engine signal computation
- codex adapter shell from verified CLI behavior
- claude adapter commands, transcript paths and structural context
- AgentAdapter trait and adapter registry
- normalized event and session types
- state directory resolution and decision log
- layered ctx config with env overrides
- add zirv ctx command family skeleton

### Fixes

- strip the equals-bound form of --append-system-prompt too
- wrap no longer panics when the prompt merge empties the argv
- restrict the judgment/distiller model child's tools
- remove optimize's module-wide dead_code allow
- friction accounting counts exec's kill and stand-down too
- stop optimize's dead-reference lint from false-positiving
- optimize's redundancy diffs actually git apply
- merge a user's own --append-system-prompt instead of dropping it
- stop hook decouples optimize hint from rot advisory
- stop leaking HOME across optimize's serial test suite
- optimize falls back to default config instead of failing
- give the supervisor tests a resolved repo path
- restore HOME after the supervisor tests
- bound the distiller, close the state dir, gate the repo config
- hold the hook exit-0 invariant at the clap layer
- carry the transcript path on turn signals
- exec argv parsing must not panic on real invocations
- scope status test's signal import to unix
- notify hook must not propagate a serialization error
- quote verbatim evidence for codex exec --model flag
- remove redundant references in format! args

### Documentation

- verified system-prompt injection facts for claude and codex
- implementation plan for zirv ctx optimize and consistent-session run
- fold optimize and simple-run into the 2.5.0 release
- approved spec for zirv ctx optimize and consistent-session run (2.6.0)
- describe what the code actually does
- Phase E plan tasks for usage pacing, verified usage-window facts
- spec amendment for usage pacing (Phase E)
- implementation plan for zirv ctx, spec amendment for PreCompact semantics
- design spec for zirv ctx autonomous context management

### Chores

- drop the blanket dead_code allows and lint the windows target
- cover relaunch-failure degradation end to end and tidy quit_child/degradation labels
- drop the now-unneeded dead_code allow in run_loop
- record scrubbed real claude transcript fixture

## v2.4.0 (2026-03-16)

### Other

- Update README with upgrade guide and fix example version
- Bump version to 2.4.0
- Replace unmaintained serde_yml with serde_yaml_ng
- Add Linux support for Homebrew and shell install script

## v2.3.0 (2026-03-16)

### Other

- Bump version to 2.3.0
- Improve exit codes and remove redundant error output
- Add --dry-run flag to preview commands without executing
- Detect unresolved placeholders before execution
- Validate param ordering and detect duplicates
- Add colored output and step progress indicators
- Add output module for colored CLI output
- Replace deprecated serde_yaml with serde_yml

## v2.2.0 (2026-03-16)

### Other

- Add optional parameters and renovate dependencies

## v2.1.0 (2026-02-24)

### Chores

- deduplicate code and improve maintainability

### Other

- Renovate

## v2.0.9 (2025-11-22)

### Other

- Renovate

## v2.0.8 (2025-10-06)

### Other

- Renovate

## v2.0.7 (2025-09-15)

### Other

- Fix windows again

## v2.0.6 (2025-09-15)

### Other

- Renovate
- Make sure multishell works on linux based platforms

## v2.0.5 (2025-09-11)

### Other

- Fix multishell on windows
- Fix multishell on windows

## v2.0.4 (2025-08-29)

### Other

- Update commit command
- Renovate
- Renovate

## v2.0.3 (2025-08-19)

### Other

- Adding slab
- Update packages

## v2.0.2 (2025-07-25)

### Other

- Bump version
- Fix cd when spawning shells

## v2.0.1 (2025-07-23)

### Other

- Fixing cd not working

## v2.0.0 (2025-07-22)

### Other

- Renovate packages
- Bump version
- Reworking concurrency to now spawn shells instead
- wip
- Making spawn shell work
- wip

## v1.0.1 (2025-07-12)

### Other

- Update packages and version
- Adding root folder to  help
- Adding download command for linux

## v1.0.0 (2025-06-11)

### Other

- Updating docs and updating modules
- Adding fallback test commands
- Adding fallback once again
- adding tests
- Adding refactore and concurrency

## v0.7.4 (2025-05-16)

### Other

- Renovating crates

## v0.7.3 (2025-05-03)

### Other

- Adding test scripts and updating run function to allow scripts with no options

## v0.7.2 (2025-05-02)

### Other

- Bump version to reflect bug fixes
- Adding build options
- Adding build options

## v0.7.1 (2025-05-02)

### Other

- "help"

## v0.7.0 (2025-05-02)

### Other

- Adding swisstables, capture function and on_failure

## v0.6.5 (2025-05-01)

### Other

- Renovate packages and change edition to 2024
- Update update_chocolatey.ps1
- Update pipeline
- Update script
- Update cd pipeline
- Update homebrew
- .
- Update cd pipeline
- update cd pipeline and update chocolatey script

## v0.6.4 (2025-04-22)

### Other

- Revert
- Revert cd
- Update cd and update script
- Remove @ from readme
- Remove logo
- Adding logo to readme
- Update readme
- Updating chocolatey_update-ps script to rename the executable to zirv.exe and changing nuspec file to list the zirv.exe file instead
- Adding chocolatey to readme as installation option

## v0.6.3 (2025-04-19)

### Other

- Bumping version and updating packages
- Rewrite VERIFICATION.txt for Chocolatey
- Update readme
- Update CD to include intel macs
- Update CD to include intel macs
- Update CD to include intel macs
- Update CD to include intel macs
- Update cd pipeline
- Adding debug
- Adding debug
- Adding debug
- Update homebrew script
- Update homebrew script
- Update homebrew script
- Update homebrew script
- Update homebrew script
- Update homebrew step
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline
- Updating cd pipeline to require approval before creating homebrew and chocolatey release
- Updating nuspec
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- update cd pipeline
- Make script executable
- adding homebrew and chocolatey

## v0.6.2 (2025-03-25)

### Other

- Bump version
- Updating help

## v0.6.1 (2025-03-25)

### Other

- Adding more example data to created file
- Update readme

## v0.6.0 (2025-03-25)

### Other

- Adding create command
- Update readme

## v0.5.0 (2025-03-24)

### Other

- Adding init command
- Fix readme
- Update readme
- Update cd pipeline

## v0.4.1 (2025-03-24)

### Other

- Update cd pipeline
- Update cd pipeline

## v0.4.0 (2025-03-23)

### Other

- Fixing global shortcuts

## v0.3.8 (2025-03-22)

### Other

- Help user create a global .zirv folder

## v0.3.7 (2025-03-22)

### Other

- Fixing help so it new lists global commands

## v0.3.6 (2025-03-22)

### Other

- Fixing verion command

## v0.3.5 (2025-03-22)

### Other

- Adding version to shortcuts

## v0.3.4 (2025-03-22)

### Other

- Fixing buildin commands

## v0.3.3 (2025-03-22)

### Other

- Adding version command

## v0.3.2 (2025-03-22)

### Other

- Adding unittests

## v0.3.1 (2025-03-22)

### Other

- Update readme with datastructures

## v0.3.0 (2025-03-22)

### Other

- Adding support for env vars
- Adding fallback lookup in root
- .
- Updating release job

## v0.2.0 (2025-03-22)

### Other

- Update tag
- Update tag grapper

## v0.1.0 (2025-03-22)

### Other

- Change permission
- .
- Get version from cargo.toml
- Change mycli to zirv
- Update windows build job
- Change mycli to zirv
- Update upload artifact
- Fix cd pipelien
- Fix lint
- Fixing test in pipeline
- Adding CI/CD workflow
- Adding help
- Rename yaml module to run as the cli now suports json and toml
- Updating readme
- Renaming shortcuts.yaml to .shortcuts.yaml
- Adding support for shortcuts
- Adding support for params
- Adding support for params
- remove commit
- Change docs
- remove some docs
- init
- init

