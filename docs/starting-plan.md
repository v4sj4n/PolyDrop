# PolyDrop starting plan

*   **Date:** 2026-12-24
*   **Design:** [project-polydrop.md](designs/project-polydrop.md). Goals, CUJs and milestones below refer to it.

This plan adds a Phase 0 to the design's three phases, because nobody has yet shown the engine working with the test phone. It also splits milestone 2 into smaller steps.

**Changed on 2026-12-24:** the author asked for the code structure first, so that the phone test runs PolyDrop itself. Parts of Phase 1 steps 1 to 5 are therefore built before Phase 0 is done.

| Phase 1 step | State |
|---|---|
| 1. File drop | Built, not tried with a real drag. The GPUI window runs on Sway and on X11 without a window manager |
| 2. Engine, workspace, CI | Done |
| 3. Engine changes | `.part` files and refusing Wi-Fi connections while hidden are done. The rest are open |
| 4. Service and command | Done, except hiding on lock and sleep. Not tried with a phone |
| 5. App window | Done, including a settings page. The safety tests are not complete |

## Starting point

Checked on 2026-12-24:

*   **Linux on the M4 Pro:** an Aurora Arch Linux ARM partition already exists.
*   **Engine version:** the commit pinned in the design is the fork's latest release, `v1.26.357.15`.
*   **ARM build:** that release has no ARM Linux download, so the fork must be built from source for the M4 Pro.
*   **AirDrop kernel fixes:** [the AWDL start fix](https://github.com/aurora-silicon/linux/pull/8039) and [the stall fix](https://github.com/omacom/linux-aurora/pull/692) are both still open.

## Phase 0: Prove it works (milestones 1 and 1b)

1.  Build PolyDrop on Aurora with the steps in the [README](../README.md), and send a photo each way with the Galaxy.
2.  Run the [milestone 1 test steps](designs/project-polydrop.md#milestone-1-test-steps) and fill in [the results](../bench/RESULTS.md). `bench/phone-test` runs the unmodified engine from a terminal, so the fork's own app is not needed.
3.  Repeat on the Intel computer, and then with MultiDrop.
4.  Alongside that, run steps 1 and 2 of the [milestone 1b test](designs/project-polydrop.md#milestone-1b-test-steps) on Aurora. They only read the Wi-Fi chip and the kernel's AWDL support. The remaining steps need an iPhone and a kernel with both fixes.

**Done when:** the author chooses to build on the fork, contribute to it, adopt MultiDrop, or stop. AirDrop results do not block Phase 1.

## Phase 1: Quick Share, the first release (milestones 2 to 4)

These steps assume Phase 0 ends with building on the fork.

| Step | Milestone | Build | Done when |
|---|---|---|---|
| 1 | 2 | Small GPUI file-drop test on Wayland | Dropping a file works; otherwise switch to GTK |
| 2 | 2 | Import the engine; set up the workspace, CI and license checks | Builds on ARM64 and x86_64 |
| 3 | 2 | [Engine changes](designs/project-polydrop.md#changes-to-the-engine) for safety: refuse connections while hidden, `.part` files, timeouts, disk check, private logs | Each change has a passing test |
| 4 | 2 | `polydropd`, the D-Bus interface and the `polydrop` command | Files can be sent to and received from the Galaxy in a terminal |
| 5 | 2 | Small app window: devices, send, accept or decline, cancel, visibility | Goals 6, 7, 11 and 12 and all safety tests pass |
| 6 | 3 | Samsung fixes found in Phase 0, and Bluetooth start | Goals 4 and 8 pass: 19 of 20 transfers succeed each way, no slower than the baseline |
| 7 | 4 | Full app, notifications, `doctor` and the Arch package | Goals 1 to 3 and 13 pass, and CUJs 1, 3 and 4 pass on GNOME, KDE and Omarchy. **First public release** |

## Phase 2: AirDrop on ARM Macs (milestone 5)

Build on whichever AirDrop back end milestone 1b proved. AirDrop stays experimental on each Mac model until that model passes goal 10 and CUJ 5 with an iPhone.

## Phase 3: AirDrop on Intel and AMD (milestone 7)

Write its design document first. Then start with Wi-Fi cards that keep normal Wi-Fi connected.

## Afterwards

*   **Milestone 8:** other Linux distributions.
*   **Milestone 9:** the Notchbar tab and Nautilus action.
*   **Milestone 6, optional:** the direct Wi-Fi experiment, any time after the first release.

## Still needed

*   The Galaxy's model and One UI version.
*   The Intel computer's Linux distribution and Wi-Fi card.
*   An iPhone. Phases 2 and 3 cannot be tested without one.
