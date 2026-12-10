# Handoff packages — 2026-12-10 — master index (public-safe)

Master handoff: [`KASCADE_MASTER_HANDOFF_2026-12-10.md`](../../KASCADE_MASTER_HANDOFF_2026-12-10.md). Each package is standalone and ends with a copy-ready continuation prompt. Packages live on the branches below (not all on one branch); read with `git show origin/<branch>:<path>`.

| # | Package | Repo (visibility) | Branch @ commit | PRs | Can start now? |
| --- | --- | --- | --- | --- | --- |
| 01 | `handoffs/2026-12-10/01_CORE_CONVERGENCE.md` (+ `patches/01_tps_dag_snapshot_observer_UNVERIFIED.patch`) | KascadeNetwork (public) | `claude/project-thread-vq1tfr` @ `878e07b` | #170, #165 | Yes: read run 48530409665 first |
| 02 | `handoffs/2026-12-10/02_UNIFIED_PHASE6_INTEGRATION.md` | KascadeNetwork (public) | `claude/project-thread-vq1tfr` @ `878e07b` | #165, #170, #168 | After owner decision #170 → #165 |
| 03 | `handoffs/2026-12-10/03_PERFORMANCE_QUALIFICATION.md` | KascadeNetwork (public) | `claude/project-thread-jd25uq` @ `2867fa5` | #172, #179 | Yes: read run 48533764757 first |
| 04 | `handoffs/2026-12-10/04_H2_ISSUANCE_AUTHENTICATION.md` | KascadeNetwork (public) | `docs/owner-decision-register-20261210` @ `412dba5` (also here) | #175, #178 | Yes: read run 48529295961 first |
| 05 | `handoffs/2026-12-10/05_KRN_IMPLEMENTATION.md` | KascadeNetwork (public) | `docs/owner-decision-register-20261210` @ `412dba5` (also here) | #173, #174, #176, #177 | Yes (unwired only) |
| 06 | `06_PHASE7_CONSENSUS.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private |
| 07 | `07_PHASE7_INDEPENDENT_SECURITY_REVIEW.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private, non-author reviewer |
| 08 | `08_WALLET_RUST_VERIFIER.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private |
| 09 | `09_DESKTOP_WALLET.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private |
| 10 | `10_ANDROID_WALLET.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private |
| 11 | `handoffs/2026-12-10/11_NETWORK_IDENTITY.md` | KascadeNetwork (public) | `docs/owner-decision-register-20261210` @ `e14923b`+ (also here) | #181, #180 | Yes: read run 48532060790 first |
| 12 | `12_WALLET_SECURITY.md` | Kascade-Desktop-Wallet (**private**) | see private index | private | Private |

Recommended execution order and ownership boundaries: master handoff §11-§12. Unresolved owner decisions: §9.

Rules for every agent: one package per agent; push only to your package's branch or a new branch; never force-push; never merge, activate, launch, or change visibility; never put Phase 7 code in this public repository; don't re-trigger CI that is still running.
