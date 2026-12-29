# PolyDrop

*   **Author:** Vasjan Çupri
*   **Status:** Draft
*   **Date:** 2026-12-24

--------------------------------------------------------------------------------

## Overview

PolyDrop is a Linux desktop app that exchanges files with nearby phones and computers, using the sharing feature those devices already have. Nothing needs to be installed on the other device.

PolyDrop ships in three phases:

| Phase | Delivers | Milestones |
|---|---|---|
| 1 | **Quick Share** with Android phones, on ARM and Intel/AMD. This is the first release | 1 to 4 |
| 2 | **AirDrop on ARM Macs** running Linux | 5 |
| 3 | **AirDrop for everyone else:** Intel and AMD computers with a supported Wi-Fi card | 7 |

Each phase ships by itself. If AirDrop fails on the test Macs in phase 2, phase 3 still goes ahead, because it uses different radio software. AirDrop is an experimental switch until it passes on a given Mac model or Wi-Fi card.

A background service does the work. The desktop app and the command-line tool are small programs that talk to it. Extensions for GNOME come last, and the app never depends on them.

Ease of use comes first, then speed. PolyDrop reuses an existing open-source Quick Share engine, which is much faster on one machine than any phone link listed under [Measurements](#measurements). Real phones have been far slower, so milestone 1 measures what limits them.

Two terms used below:

*   **Aurora** is the Linux kernel project for Apple Silicon Macs. "ARM Mac" in this document always means such a Mac running Linux.
*   **AWDL** is the direct Wi-Fi link that AirDrop uses.

## The Problem

A Linux user who wants to move a video from their phone to their computer has three poor options:

1.  **A cloud service or chat app.** The file crosses the internet to travel across a desk, and some services recompress it.
2.  **The same third-party app on both devices.** This fails when the other person will not install anything.
3.  **An existing Linux project.** Each leaves a gap:
    *   [RQuickShare](https://github.com/Martichou/rquickshare) had its last release in February 2025. Some newer Pixels cannot find it ([issue 425](https://github.com/Martichou/rquickshare/issues/425)).
    *   [asulwer's fork](https://github.com/asulwer/rquickshare) of RQuickShare is active, but it has no GNOME or command-line integration, and it still has the gaps listed under [Changes to the engine](#changes-to-the-engine).
    *   [Omdrop](https://github.com/netmojo-systems/omdrop-plugin) covers AirDrop only and is built for the Omarchy desktop.
    *   [MultiDrop](https://github.com/digitaldanis/multidrop) covers both protocols in Python and is in beta. Its Quick Share works only over Wi-Fi, and no support for ARM Macs was found in its source. Milestone 1 tests it beside the fork.

## Goals

### Ease of use

1.  **Quick to start.** After installing the package, a user receives a first file in three actions without a terminal: open the app, turn on visibility, accept.
2.  **Everything is in the app.** Sending, receiving, accepting, cancelling and visibility all work there, with no extension installed.
3.  **Failures say what to do.** A blocked firewall, missing Bluetooth or no shared network each show one plain sentence with the fix.

### Speed

4.  **Use the link.** The target for a 1 GB Quick Share transfer is 90% of the speed `iperf3` measures between the same phone and computer, on the same network, in the same direction. `iperf3` uses one TCP stream for 30 seconds, and its runs alternate with transfers. The release gate is lower: never slower than the milestone 1 baseline for that phone and network.
5.  **Record the engine's own speed.** With no network involved, the expected figures are 400 MB/s on an M4 Pro and 200 MB/s on the Intel test computer. This is a record, not a gate.
6.  **Start fast.** On a shared network, the first byte moves within 0.5 seconds of the user accepting.
7.  **Stay light when idle.** Over 10 minutes, visible with no transfer, the service averages under 0.1% CPU and stays under 20 MB of memory.

### Coverage

8.  **Samsung Galaxy works in both directions.** 19 of 20 transfers succeed each way, including files over 500 MB. This is the release gate, because a Galaxy is the test phone available. Other brands are listed as untested until one of their phones passes.
9.  **Pixels that drop off Wi-Fi still complete a transfer.** Some Pixels disconnect from 5 GHz Wi-Fi while their share sheet is open. This is not a release gate until a Pixel is available for testing.
10. **AirDrop earns its place on each Mac model and each Wi-Fi card.** It stays experimental until that model or card passes 19 of 20 transfers each way with an iPhone, including one file over 100 MB, and normal Wi-Fi still works afterwards.

### Safety

11. **Hidden means closed.** While hidden, the computer cannot be found as a receiver and refuses new connections, over both Wi-Fi and Bluetooth. Transfers already accepted may finish.
12. **Nothing is saved without consent.** Accepted files land only in the download folder, never replace an existing file, and are never executable. Failed transfers leave nothing behind. After a crash or power loss, leftovers are removed at the next start.

### Licensing

13. **Every reused library is credited**, with its license text shipped in the app and the packages.

## Non-Goals

*   **AirDrop in the first release.** It arrives in phases 2 and 3.
*   **AirDrop to Android phones.** Newer Samsung and Pixel phones support it, but PolyDrop always uses Quick Share for Android.
*   **A KDE widget in the first release.** The desktop app and notifications work on KDE.
*   **A "trusted devices" mode.** The engine cannot prove which Android phone is connecting, so the setting would promise something it cannot deliver.
*   **A phone app, transfers over the internet, Wi-Fi driver work, and Windows or macOS versions.**

## Open Questions

*   **Does sending to a Samsung need a QR code?** MultiDrop's notes say Samsung phones ignore the Bluetooth wake-up. Milestone 1 answers this. If so, QR sending becomes part of phase 1.
*   **Which Galaxy model and One UI version is the test phone?** Record it in `bench/RESULTS.md`.
*   **Is an iPhone available?** Phases 2 and 3 cannot be tested without one.
*   **AirDrop on the M4 Pro.** The 16-inch M4 Pro has a Broadcom BCM4388 Wi-Fi chip. Omdrop's driver supports that chip and reports receiving from an iPhone on an M2 Pro with it. Sending is not reported on it, and no report was found for any M3, M4 or M5 Mac. The hardware test in milestone 1 answers this.
*   **AirDrop on the M5.** The 14-inch M5 (`apple,j704`) has a BCM4388 (`14e4:4434`), the same chip as the M4 Pro. Its radio is untested.
*   **AirDrop on Intel and AMD.** [Owly](https://github.com/t4t5/owly) lists many cards as working in both directions. On nearly every working Intel card, normal Wi-Fi is off for as long as AirDrop is visible, searching or sending. Speed is also low: about 1.3 MB/s receiving and 0.5 MB/s sending on a MediaTek MT7925, and 10 to 17 seconds for one photo on an Intel AX201. Phase 3's design must decide how to present this.
*   **Direct Wi-Fi.** Built on 2026-12-25 for sending, at the author's request and ahead of milestone 6. One phone and one computer have been measured: 57 MB/s on a Galaxy S25 Ultra's own Wi-Fi, against 3 to 4 MB/s through the router while the phone was on 2.4 GHz. Normal Wi-Fi does not stay connected: it was away for 8 seconds. Other phones and Wi-Fi cards are untested.

## Critical User Journeys (CUJs)

### CUJ 1: Send a video to a Samsung phone

*   **Given**: the laptop and phone are on the same Wi-Fi network, and Quick Share on the phone is set to receive.
*   **When**: the user drops a 1 GB video on the phone's name in PolyDrop and the phone's owner accepts.
*   **Then**: the transfer starts within 0.5 seconds of accepting, both sides show the same 4-digit code, and PolyDrop shows "Sent". Speed meets goal 4.

### CUJ 2: Receive photos from a Pixel that dropped off Wi-Fi (needs a Pixel to test)

*   **Given**: PolyDrop is visible, Bluetooth is on, and the Pixel leaves 5 GHz Wi-Fi when its share sheet opens.
*   **When**: the user picks the laptop on the phone.
*   **Then**: PolyDrop is listed through Bluetooth, asks for consent showing the 4-digit code, and moves the transfer to Wi-Fi once the phone rejoins the network.

### CUJ 3: Accept a file with no PolyDrop window open

*   **Given**: PolyDrop was made visible for 10 minutes and its window is closed.
*   **When**: a nearby phone sends a file.
*   **Then**: a desktop notification shows the sender's name, the files, the size and the code, with Accept and Decline. No answer within 30 seconds counts as Decline.

### CUJ 4: Lock the laptop while visible

*   **Given**: PolyDrop is visible until the screen locks.
*   **When**: the user locks the screen or closes the lid.
*   **Then**: PolyDrop becomes hidden and stays hidden after unlock or wake. A Quick Share transfer already accepted continues when the screen locks. Sleep interrupts it and removes the partial file.

### CUJ 5: Send to an iPhone (phases 2 and 3)

*   **Given**: the user turned on experimental AirDrop on a computer with a supported radio: an ARM Mac in phase 2, or an Intel or AMD computer in phase 3. If AirDrop will turn normal Wi-Fi off, the app said so first.
*   **When**: the user sends a photo to an iPhone set to "Everyone for 10 Minutes".
*   **Then**: the iPhone asks its owner to accept, and the photo arrives.

## Technical Plan (Architecture)

### Measurements

These results shaped the design. The first group was measured for this plan with Rust 1.100 on Linux ARM, in a Docker virtual machine on an M4 Pro.

| What | Result |
|---|---|
| Fork's engine, 2 GB file, sender and receiver on one machine | 449 to 582 MB/s |
| Fork's encryption library: encrypt / decrypt / integrity check | 1,779 / 8,215 / 3,109 MB/s |
| Original RQuickShare's library: encrypt / decrypt | 333 / 417 MB/s |

The second group comes from other people's published tests.

| Link | Speed |
|---|---|
| 16" M4 Pro (J616s, BCM4388) on Aurora, `iperf3` | [36 MB/s up, 29 MB/s down](https://github.com/aurora-silicon/linux/pull/1583); network setup not described |
| An older MacBook (BCM43602) with the same driver, 80 MHz channel, upload | [56 to 67 MB/s, later 77 MB/s](https://github.com/cyluss/b43-next/issues/285) |
| The fork with a real phone, on shared Wi-Fi | [3.8 MB/s receiving, 5.3 MB/s sending](https://github.com/asulwer/rquickshare/blob/942de161ff420d9f38944fecf559dcb381ee59fe/TODO.md); link speed not stated |
| Galaxy S21 Ultra near its router | [about 115 MB/s at 80 MHz, 200 MB/s at 160 MHz](https://dl.ifip.org/db/conf/networking/networking2024/1571003562.pdf) |
| AirDrop, M1 Pro on Linux, best runs of an experimental setup; others were slower or failed | [16 to 21 MB/s to a Mac](https://github.com/netmojo-systems/omdrop-awdl/pull/103); [5.5 to 9 MB/s to an iPhone](https://github.com/omacom/linux-aurora/pull/692) |

Two conclusions follow:

1.  **The engine is not the limit on one machine.** On the M4 Pro it is at least twice as fast as the fastest phone link listed. That does not explain the low figures with a real phone, so milestone 1 looks for the cause before any speed work is planned.
2.  **Quick Share suits Android on ARM Macs.** It can use the full Wi-Fi link and needs no special kernel.

### Components

```text
     Desktop app         Command line        Notifications
       (GPUI)             (polydrop)       (Accept/Decline)
          |                   |                   |
          +-------------------+-------------------+
                              |  session D-Bus
                              v
  +------------------------------------------------------------+
  | polydropd  (one user process, no root)                     |
  |                                                            |
  |  visibility timer   transfer list   history   config       |
  |                                                            |
  |  quickshare module              airdrop module             |
  |  (engine linked in)             (phases 2 and 3)           |
  +---------|-----------------------------|--------------------+
            |                             |
   Wi-Fi network + Bluetooth     separate radio helper (root)
            |                    Omdrop on Macs, Owly on PCs
            |                             |
      Android phones                Apple devices
```

**`polydropd`** handles all Quick Share file and network access. It starts on demand through D-Bus, runs as a systemd user service and stays until the user logs out. It creates its own transfer IDs, because the engine reuses one ID for every Bluetooth transfer.

**The Quick Share engine** is asulwer's fork, imported into the repository and linked into `polydropd`. It is pinned to commit `942de161ff420d9f38944fecf559dcb381ee59fe`. PolyDrop carries a short list of changes and offers each one upstream.

**The AirDrop module** hides its back end behind one internal interface: check readiness, discover, send, report a request, answer it, cancel, and hold or release the radio.

*   **First choice, for both phases:** Owly's `owly-airdrop` Rust library (MIT). PolyDrop then shows its own prompt and applies its own file rules everywhere. The radio comes from Omdrop's driver on Macs and from Owly's service, `owlyd`, on PCs. Nobody has shown this library working over the Mac radio link, so milestone 1 tests it.
*   **Fallback on Macs:** run the `omdrop` command. Some rules then change, and the app must say so: Omdrop shows its own prompt for 45 seconds, sending makes the computer visible for a while, and hiding can cut off an incoming file.

Phase 3 gets its own design document.

**The app and its service never run as root.** AirDrop depends on the separate radio helpers above, which do. PolyDrop adds three optional scripts of its own. Each checks its arguments against a fixed list and runs through polkit. `polydrop-radio-off` turns the AirDrop radio off after a session. `polydrop-radio-share` warms the radio up before one, and gives AirDrop most of the adapter's time while a file moves. `polydrop-channel-scan` asks for a scan of one Wi-Fi channel, to find a phone's own Wi-Fi sooner.

### Choosing the link

1.  **Use the shared network at once.** Nothing is negotiated first, so small files are not delayed. The engine's current choice of address stays. Milestone 1 records which address phones use, and a preference for the cable is added only if it is measurably faster.
2.  **Receiving with no shared network starts over Bluetooth** and moves to Wi-Fi as soon as the phone joins. Bluetooth runs at about 75 KB/s. If the phone has not joined within 60 seconds and more than 10 MB remains, the transfer stops and the app asks the user to connect the phone to Wi-Fi.
3.  **A large file leaves a slow network.** When the phone says it is on 2.4 GHz and the file is about 40 MB or more, the send starts over Bluetooth and moves to the phone's own Wi-Fi. The computer looks for that network while still on its own, leaves only once it is in sight and the receiver has accepted, and returns afterwards. NetworkManager holds the connection in memory for PolyDrop alone, so a crash ends it. If it cannot be reached, the send starts again on the shared network, and stays there for 10 minutes. With no shared network, a phone found over Bluetooth takes the same route.
4.  **AirDrop and Quick Share share one Wi-Fi card.** AirDrop does not start while a Quick Share transfer runs, and the app says why. If AirDrop is already on, a file that takes the direct route pauses it and starts it again for the time it had left. For other cards, phase 3's design sets the rule for each mode. AirDrop search starts only when the user asks for it.
5.  **Tell the user what would be faster.** If a transfer over 500 MB runs on a 2.4 GHz network, the app suggests 5 GHz.

The engine listens on two fixed ports, so a firewall rule is possible: 8898 for new connections, which can be changed, and 8899 for the move from Bluetooth to Wi-Fi. When the firewall blocks them, the app says so.

### Changes to the engine

Checked against the pinned commit by reading its source. Paths are inside `core_lib/src/`.

| Change | Why | Where |
|---|---|---|
| Report the operating system as Android | The engine reports Linux. Notes from [Bada](https://github.com/kyujin-cho/Bada) say some Samsung versions silently drop such devices | `hdl/inbound.rs`, `hdl/outbound.rs` |
| Other Samsung fields: multiplex setting, safe disconnect, use case | Bada's notes require them. MultiDrop works with Samsung while reporting Linux, so add only what the test phone needs | Same files, and the protocol definitions |
| Refuse new Wi-Fi connections while hidden | The server accepts them today. The separate port for accepted transfers stays open | `manager.rs` |
| Refuse new Bluetooth connections while hidden | Hiding stops advertising, but the Bluetooth listener still accepts | `hdl/blea_recv_linux.rs`, `hdl/blea_l2cap.rs` |
| Turn off background scanning for nearby alerts | It is on by default and can disturb Bluetooth mice and keyboards | Existing engine setting |
| Write to a hidden `.part` file, then rename without replacing | Files get their final name on accept, so a crash leaves a broken file that looks complete. A cancelled transfer leaves one too | `hdl/inbound.rs`, `hdl/info.rs`, `utils.rs` |
| Check free disk space before asking the user | No such check exists | `hdl/inbound.rs` |
| Decline after 30 seconds without an answer | No timeout exists | `hdl/inbound.rs` |
| Fail after 30 seconds without data | A lost phone can otherwise hang a transfer forever | `hdl/frame_reader.rs` |
| Send empty files | The engine never finishes a transfer that has an empty file in it. Until this is fixed, the service refuses them | `hdl/outbound.rs` |
| Keep names, text and codes out of the default log | The engine logs file names and transfer details | `manager.rs`, `hdl/inbound.rs`, `hdl/outbound.rs` |

In a transfer of several files, files that finished are kept when a later one fails, and the app lists both.

The engine already strips folders from incoming filenames and refuses to overwrite existing files.

### Phones that show up twice

A newer Android phone can appear through both protocols. The service lists both entries. The window shows one card with a "Quick Share" / "AirDrop" switch when exactly one entry of each protocol has the same name, and starts with Quick Share unless only AirDrop can be used now. Names can be shared or faked, so entries that could be different devices keep their own cards, and the card always shows which protocol is selected.

### Visibility

`polydropd` owns one deadline per protocol. The choices are hidden, 5 minutes, 10 minutes and until the screen locks.

*   **Screen lock and sleep** make every protocol hidden. PolyDrop never becomes visible again by itself.
*   **Lock detection** watches the session's `LockedHint` in `systemd-logind`, because the `Lock` signal only asks for a lock. It is tested on GNOME, KDE and Omarchy. Where it does not work, "until the screen locks" is not offered.
*   **Sleep** waits briefly for PolyDrop, through a `systemd-logind` delay lock, while it hides and cancels transfers.
*   **Requests still waiting** for an answer are declined when PolyDrop hides.
*   **A restart** always begins hidden, and also turns off any AirDrop radio left on by a crash.

### D-Bus interface

*   **Service:** `io.github.v4sj4n.PolyDrop`
*   **Path:** `/io/github/v4sj4n/PolyDrop`
*   **Interface:** `io.github.v4sj4n.PolyDrop1`. It is private and may change until milestone 9, when the first outside client arrives. After that, the number changes only when a change would break clients.

`protocol` is always the string `quickshare` or `airdrop`.

| Method | Arguments | Result |
|---|---|---|
| `SetVisibility` | `s` protocol, `u` seconds. 0 hides; 4294967295 means until the screen locks | none |
| `StartDiscovery`, `StopDiscovery` | `s` protocol. Search runs while any client wants it. A client that disconnects is counted as stopped | none |
| `SendFiles` | `s` device ID, `as` absolute paths | `s` transfer ID |
| `AcceptTransfer`, `RejectTransfer`, `CancelTransfer` | `s` transfer ID | none |
| `GetHistory` | `u` limit | `aa{sv}` |
| `ClearHistory` | none | none |

| Property | Type | Content |
|---|---|---|
| `Devices` | `aa{sv}` | `id`, `name`, `type`, `protocol`. An ID is valid only while the device is listed |
| `Transfers` | `aa{sv}` | `id`, `direction`, `device`, `protocol`, `files`, `size`, `done`, `state`, `code`, `expires`, `paths`, `hint`. Unknown values are left out |
| `Visibility` | `a{st}` | Deadline for each protocol, in seconds since 1970. 0 is hidden; 18446744073709551615 is until the screen locks |
| `Capabilities` | `a{sa{sv}}` | For each protocol: `available`, `keeps_wifi`, `experimental`, and `reason`, a plain sentence |
| `DeviceName`, `DownloadDir` | `s`, writable | Settings |
| `HistoryEnabled`, `AirdropEnabled` | `b`, writable | Settings |

`state` is one of `waiting`, `transferring`, `completed`, `declined`, `expired`, `cancelled` or `failed`.

| Signal | Arguments |
|---|---|
| `TransferRequested` | `s` transfer ID, `a{sv}` with the same keys as `Transfers` |
| `TransferProgress` | `s` transfer ID, `t` bytes done, `t` total (0 if unknown), `t` bytes per second. At most 5 per second |
| `TransferFinished` | `s` transfer ID, `s` state, `s` plain-English message, `as` saved paths |

| Error, under `io.github.v4sj4n.PolyDrop1.Error` | When |
|---|---|
| `NotFound` | Unknown device or transfer ID |
| `Unavailable` | The protocol cannot run now; the message says why |
| `NotSupported` | The device or protocol cannot take this content |
| `InvalidFile` | A path is missing, unreadable or a folder |
| `Busy` | That device already has a transfer running |

Too little disk space for an incoming transfer declines it before the user is asked, and `TransferFinished` explains why.

**The 4-digit code** is derived from the encrypted connection, so both devices show the same one. The app asks the user to compare them, when sending as well as receiving.

**Text and links** are declined in phase 1 with a clear message.

**Trust boundary:** any program running as the same user can call this interface. Such a program can already read the user's files, so PolyDrop does not try to defend against it. The README states this.

### Stored data

| File | Content |
|---|---|
| `~/.config/polydrop/config.toml` | `device_name`, `download_dir`, `airdrop_enabled` (default off), `history_enabled` (default on), `port` (default 8898). If the file is invalid, defaults apply, the app reports it, and the file is not overwritten |
| `~/.local/state/polydrop/history.json` | Last 100 transfers: time, device name, file names, size, result. No file contents |

Received files go to the user's download folder.

### Interfaces

*   **Desktop app (GPUI).** One window: device list, running transfers, recent files, and a settings page. Dropping files on a device sends them, and a file browser does the same. The window does not depend on a desktop environment: it uses no GTK, Qt, tray icon or desktop portal, and draws its own file browser. It draws a title bar only where the desktop or window manager does not. Closing the window ends its process, not the service.
*   **Command line (`polydrop`).** `devices`, `send`, `visible 10m`, `hide`, `status`, `watch`, `accept ID`, `reject ID`, `cancel ID` and `doctor`. If two devices share a name, `send` asks for the ID. `doctor` reports the firewall, Bluetooth, the Wi-Fi band and AirDrop readiness, and prints a suggested fix. It changes nothing.

These two come last, in milestone 9:

*   **Notchbar tab.** Notchbar is the author's GNOME extension, which shows one status at a time in a bar at the top of the screen. PolyDrop adds a Share tab, shown only when `polydropd` is installed. An incoming request ranks above everything, and a running transfer ranks just below an AI agent that is waiting.
*   **Nautilus action.** "Send with PolyDrop" opens the app with the files loaded. It replaces dragging files onto the notch: an extension developer reported getting [no access to the dragged files](https://discourse.gnome.org/t/dragging-files-from-nautilus-to-an-extension-widget/25328), and no solution was posted.

## Alternatives Considered

The author decided the first two. The others were rejected while drafting, and the author can reverse them.

### Alternative A: AirDrop on Intel and AMD before phase 3

*   **Pros**: one feature set on every computer. [Owly](https://github.com/t4t5/owly) supports many cards.
*   **Cons**: slow, and most Intel cards lose normal Wi-Fi during a transfer.
*   **Reason for Rejection**: Quick Share covers these computers from the first release and can use the full Wi-Fi link. AirDrop there is slower and can interrupt Wi-Fi, so it follows in phase 3.

### Alternative B: AirDrop for Android phones that support it

*   **Pros**: one protocol for all phones on ARM Macs.
*   **Cons**: needs kernel support that is unproven on the author's Macs. Published Linux speeds are below normal Wi-Fi speeds on the same class of machine.
*   **Reason for Rejection**: Quick Share can use the full Wi-Fi link and needs no special kernel or radio driver.

### Alternative C: Write a new Quick Share engine

*   **Pros**: any license, and full control.
*   **Cons**: repeats the fork's Bluetooth work and Pixel fixes. The benchmark shows no speed to gain.
*   **Reason for Rejection**: more work for the same speed. The author accepted GPL-3.0, so the license is not a reason to avoid the fork.

### Alternative D: Rebuild the fork's transfer path for several CPU cores

*   **Pros**: higher speed in a test with no network.
*   **Cons**: rewrites the most delicate code in the engine.
*   **Reason for Rejection**: the engine already runs at more than twice the fastest phone link listed. Revisit only if milestone 1 shows that the engine limits real transfers.

### Alternative E: Use original RQuickShare

*   **Pros**: the best-known project.
*   **Cons**: slower encryption, no filename checks, no Bluetooth receiving, and a dependency under the AGPL-3.0 license.
*   **Reason for Rejection**: the fork fixes all four.

### Alternative F: Eleven crates, SQLite and eight packages

*   **Pros**: eleven small crates, SQLite history, a KDE widget and eight packages allow more independent parts.
*   **Cons**: each part needs its own upkeep by one developer. A list of 100 past transfers does not need a database.
*   **Reason for Rejection**: four crates, one JSON file and one package do the same job for the first release.

### Alternative G: Adopt MultiDrop

*   **Pros**: already has a service, an app, a command line and both protocols.
*   **Cons**: its Quick Share is Wi-Fi only, so phones that drop off Wi-Fi cannot start over Bluetooth. No ARM Mac support was found.
*   **Reason for Rejection**: it misses goal 9 and phase 2. Milestone 1 still tests it beside the fork, and this is reversed if it works clearly better with the Samsung.

### Alternative H: One app with no background service

*   **Pros**: fewer parts and no D-Bus interface.
*   **Cons**: nothing can be received with the window closed.
*   **Reason for Rejection**: CUJ 3 needs a process that outlives the window.

### Alternative I: GTK or Qt instead of GPUI

*   **Pros**: mature on Linux, with proven file drop.
*   **Cons**: a GTK app looks foreign on KDE and a Qt app on GNOME. Qt also needs bindings to work with Rust.
*   **Reason for Rejection**: GPUI gives one look everywhere and is written in Rust. If file drop fails on Wayland at the start of milestone 2, switch to GTK before building more.
*   **Later**: GNOME and KDE each got a native app beside the GPUI one: `crates/polydrop-gtk` (GTK 4, libadwaita) and `crates/polydrop-kde` (Kirigami, through CXX-Qt). Each looks at home on its own desktop, which answers the main objection. `crates/polydrop-client` holds the D-Bus client and the wording for all three.

## Risks

| Risk | Response |
|---|---|
| The engine does not work with the Samsung | Milestone 1 finds out first and ends with a decision |
| AirDrop fails on the test Macs | Ship phase 1, then go to phase 3 |
| The two kernel fixes AirDrop needs on Macs are not merged | `Capabilities` reports the missing support. No custom kernel is shipped |
| The fork goes quiet or has a security bug | Its source is in this repository, so PolyDrop can carry the fix |
| Google, Samsung or Apple change a protocol | `bench/RESULTS.md` records phone software versions, and each release repeats the phone tests |
| Owly's library changes before 1.0 | Pin an exact version behind the internal interface |

--------------------------------------------------------------------------------

## Non-Functional Requirements

### Security and privacy

*   Incoming data is handled by an unprivileged process.
*   One pending request per sender and five in total. Further requests are declined without a notification.
*   Links are never opened, and files are never launched, without a click.
*   Logs contain no file names, text contents or 4-digit codes at the default level.
*   **Encryption can be reduced on some direct links.** On a phone's own Wi-Fi network, some phones send file data protected only by the Wi-Fi password. The Galaxy S25 Ultra does. The app says so in its settings.

### Licensing

The author has decided that PolyDrop is open source under GPL-3.0.

| Component | License | Duty |
|---|---|---|
| PolyDrop's own code | GPL-3.0-or-later | Publish the source |
| Quick Share engine (asulwer's fork) | GPL-3.0-only | Keep notices, record changes. The `polydropd` program as a whole is under GPL-3.0 |
| GPUI, gpui-component | Apache-2.0 | Ship the license and notices |
| Omdrop | MIT | Separate program or radio helper, credited in the app |
| Owly: `owly-airdrop` library, `owlyd` service | MIT | Library linked, service separate. Ship the license |
| omdrop-awdl (radio driver) | GPL-2.0-only | Separate package. Never copy its code into PolyDrop |
| Notchbar | GPL-2.0-or-later | Separate program, over D-Bus |

The names "AirDrop" and "Quick Share" describe compatibility only. They do not appear in the product name or icon.

### Rollout

*   Releases before 1.0 support Arch Linux, on ARM (including Omarchy on Aurora) and x86_64. Other distributions follow in milestone 8.
*   Removing the package leaves the two files under Stored data, received files and system log entries. AirDrop helpers are removed separately. The README explains each.

--------------------------------------------------------------------------------

## Additional Resources

*   [Quick Share source from Google](https://github.com/google/nearby)
*   [Bada](https://github.com/kyujin-cho/Bada): notes on Samsung behaviour
*   [AWDL fails to start on current Aurora kernels](https://github.com/aurora-silicon/linux/issues/7994) and its [open fix](https://github.com/aurora-silicon/linux/pull/8039)
*   [Open fix for stalled iPhone transfers](https://github.com/omacom/linux-aurora/pull/692)
*   [A similar proposal on Owly's tracker](https://github.com/t4t5/owly/issues/177)

## Future Improvements

*   **A KDE Plasma widget** on the same D-Bus interface.
*   **QR code sending**, unless milestone 1 moves it into phase 1.
*   **Text and links**, sent and received.
*   **Faster AirDrop.** Keeping the radio on AirDrop for the whole transfer, combined with the stall fix, is the likeliest gain. Nobody has tested the two together.

--------------------------------------------------------------------------------

## Detailed Implementation Plan

### Milestones

If a check fails, work stops until the author decides how to proceed. Time estimates are left out until milestone 1 shows how the phone behaves.

| # | Phase | Deliver | Check |
|---|---|---|---|
| 1 | 1 | **Phone test.** Run the unmodified fork's own app, and MultiDrop, with the Samsung on the M4 Pro (running Linux) and the Intel computer. Follow [the test steps](#milestone-1-test-steps) | `bench/RESULTS.md` has every result, and the author has chosen: build on the fork, contribute to it, adopt MultiDrop, or stop |
| 1b | 2 | **AirDrop hardware test** on the M4 Pro, needing an iPhone and Linux on the Mac. Runs beside milestone 1 and blocks nothing | A recorded yes or no for the radio, for sending, for receiving, and for the `owly-airdrop` library |
| 2 | 1 | **Service, command line and a small app window:** devices, send, accept or decline, cancel, visibility. Includes the engine changes. First step: prove file drop into GPUI on Wayland | Goals 6, 7, 11 and 12 pass, and the safety tests pass |
| 3 | 1 | **Samsung coverage and Bluetooth start.** Includes any Samsung changes milestone 1 showed are needed | Goals 4 and 8 pass. Goal 9 and CUJ 2 pass if a Pixel is available |
| 4 | 1 | **Complete app and Arch package.** First public release, Quick Share only | Goals 1 to 3 and 13 pass. CUJs 1, 3 and 4 pass on GNOME, KDE and Omarchy |
| 5 | 2 | **AirDrop on ARM Macs.** Build the AirDrop module on the back end that milestone 1b proved | The switch appears on every Apple Silicon Mac with Broadcom Wi-Fi, tested or not. A model loses the "experimental" label when goal 10 and CUJ 5 pass. Macs without Broadcom Wi-Fi show no switch |
| 6 | Optional | **Direct Wi-Fi experiment**, by hand, before writing code. Join a phone's Wi-Fi Direct network, first through NetworkManager, and run `iperf3` | Build it only if one phone reaches at least 1.3 times the shared-network speed and normal Wi-Fi stays connected. It then gets its own design document |
| 7 | 3 | **AirDrop on Intel and AMD** through Owly. Start with cards that keep normal Wi-Fi connected: MediaTek MT7925 and Realtek RTL8852AE, BE and CE, with the router on channel 6, 44 or 149. Write its design document first | Goal 10 and CUJ 5 pass on at least one Intel or AMD computer. Unsupported cards and channels show a plain reason |
| 8 | After 3 | **Other Linux distributions**, starting with one Debian-based and one Fedora-based | A fresh install completes CUJs 1 and 3 on each. The README says whether AirDrop is supported there |
| 9 | Last | **Extension integrations:** Notchbar tab and Nautilus action | `make check` passes in the Notchbar repository. A request can be accepted from the notch, and "Send with PolyDrop" opens the app with the files loaded |

The phases run in order. Milestone 6 can run any time after milestone 4 and blocks nothing. CUJs 1, 3 and 4 must pass with no extension installed.

### Milestone 1 test steps

For the fork, then for MultiDrop:

1.  Record the Galaxy model, One UI version, computer, Wi-Fi card, band and router channel.
2.  Measure the link with `iperf3` in both directions, using an `iperf3` app on the phone.
3.  **Phone to computer:** does the computer appear in the share sheet? Send a photo, then a 1 GB video. Record success, time and speed.
4.  **Computer to phone:** does the phone appear, with it set to receive from everyone? If not, repeat with a QR code. Send the same two files.
5.  Turn off the phone's Wi-Fi and send a photo to the computer. Does it arrive over Bluetooth?
6.  If a step fails with the fork, retry with a throwaway build that reports Android, then add Bada's other Samsung fields one at a time.
7.  Repeat the photo 20 times each way with the better project.

### Milestone 1b test steps

1.  Run `lspci -nnk | grep -iA3 network`. The M4 Pro should show `14e4:4434` with `brcmfmac`. If the driver differs, stop.
2.  Run `modinfo -F parm brcmfmac | grep awdl` to see whether the kernel supports AWDL. Use one with [the AWDL start fix](https://github.com/aurora-silicon/linux/pull/8039) and [the stall fix](https://github.com/omacom/linux-aurora/pull/692).
3.  With Omdrop's helpers installed, run `sudo /usr/lib/omdrop/awdl-up`. `awdl0` should appear and normal Wi-Fi should still work.
4.  Run `omdrop receive-mode ask`, then `omdrop on 10m`. `/sys/class/net/awdl0/carrier` should read 1.
5.  Send a photo to an iPhone set to "Everyone for 10 Minutes", receive one back, then check normal Wi-Fi.
6.  Repeat step 5 with a small test program that uses `owly-airdrop` over `awdl0`.

### Target Files to Create/Modify

Paths are relative to the root of the PolyDrop repository unless the heading says otherwise. Numbers in brackets are milestones. Files for milestone 5 and later are outlines, planned in detail when the milestone starts.

#### 1. Workspace and legal files

*   **`Cargo.toml`, `Cargo.lock`** (Create) [2]: workspace with four crates. It excludes `vendor/quickshare`, which has its own workspace, and uses `core_lib` as a path dependency. Release builds use link-time optimization, as the fork does.
*   **`LICENSE`** (Create): GPL-3.0 text.
*   **`README.md`** (Modify): what works on which hardware, the trust boundary, how to remove stored data, and credits.
*   **`about.toml`, `THIRD_PARTY_LICENSES.html`** (Create): settings for and output of `cargo-about`, so credits are generated instead of maintained by hand.
*   **`deny.toml`** (Create) [2]: the list of allowed licenses for `cargo-deny`. CI fails on any other.
*   **`.github/workflows/check.yml`** (Create): build, tests, lint and license check on x86_64 and ARM64.

#### 2. Quick Share engine: `vendor/quickshare/` (Create, then Modify)

*   **`vendor/quickshare/`** [2]: import asulwer's repository with `git subtree add --squash`, at the commit named under Components. The commit's ID is in the import commit, and its history stays upstream. Only `core_lib`, the engine, is built.
*   **`vendor/quickshare/POLYDROP-CHANGES.md`** (Create) [2]: each change, its date and its upstream pull request. GPL-3.0 section 5(a) requires a dated notice that the work was modified.
*   **Files under `vendor/quickshare/core_lib/src/`** (Modify) [2, 3]: as listed in the "Where" column of [Changes to the engine](#changes-to-the-engine).
*   **`vendor/quickshare/core_lib/src/hdl/tests.rs`** (Modify) [2]: tests for each engine change, and a file transfer speed test marked `#[ignore]`.

#### 3. D-Bus definitions: `crates/polydrop-dbus/` (Create)

*   **`crates/polydrop-dbus/Cargo.toml`**: crate definition using `zbus`.
*   **`crates/polydrop-dbus/io.github.v4sj4n.PolyDrop1.xml`**: the interface above, under the MIT license so that Notchbar can copy it. A test compares it with what `polydropd` really offers.
*   **`crates/polydrop-dbus/src/lib.rs`**: shared types and one client, used by both the app and the command line.

#### 4. Service: `crates/polydropd/` (Create)

*   **`crates/polydropd/Cargo.toml`**: crate definition.
*   **`crates/polydropd/src/main.rs`**: startup, removal of leftover `.part` files, and logging to the system journal.
*   **`crates/polydropd/src/bus.rs`**: the D-Bus interface, and tracking of which clients want discovery.
*   **`crates/polydropd/src/service.rs`**: the one task that owns the state. It takes commands from D-Bus and events from the engine, one at a time.
*   **`crates/polydropd/src/state.rs`**: the device list, transfer list, transfer IDs and request limits. Plain data and functions, tested without a network.
*   **`crates/polydropd/src/visibility.rs`**: one deadline per protocol. Hides on lock and sleep as described under Visibility, and finds the graphical session through `systemd-logind`.
*   **`crates/polydropd/src/quickshare.rs`**: starts the engine, turns off its nearby alerts, and converts its messages into state changes.
*   **`crates/polydropd/src/network.rs`**: reads the Wi-Fi band from NetworkManager for the speed hint, and checks whether the firewall blocks the two ports.
*   **`crates/polydropd/src/airdrop.rs`** [5]: the internal AirDrop interface and its Mac back end. Milestone 7 adds the PC back end.
*   **`crates/polydropd/src/notify.rs`**: desktop notifications with Accept and Decline, and the 4-digit code.
*   **`crates/polydropd/src/history.rs`**: reads and writes the last 100 transfers.
*   **`crates/polydropd/src/config.rs`**: reads and writes the settings file. An invalid file is reported and left untouched.
*   **`crates/polydropd/tests/daemon.rs`**: sends a file between two services. Each has its own network namespace, D-Bus session, settings and download folder, because the engine ignores devices with its own address.

#### 5. Command line: `crates/polydrop-cli/` (Create)

*   **`crates/polydrop-cli/Cargo.toml`**: crate definition. The program is named `polydrop`.
*   **`crates/polydrop-cli/src/main.rs`**: the commands listed under Interfaces, with `--json` for scripts.
*   **`crates/polydrop-cli/src/doctor.rs`**: checks and a plain fix for each problem found.

#### 6. Desktop app: `crates/polydrop-ui/` (Create)

*   **`crates/polydrop-ui/Cargo.toml`**: pins exact versions of GPUI and gpui-component that are confirmed to work together at the start of milestone 2. GPUI is before 1.0, so its API may change between releases.
*   **`crates/polydrop-ui/src/main.rs`**: opens the window, and accepts file paths from the Nautilus action.
*   **`crates/polydrop-ui/src/window.rs`**: the window, and what it shows when the service is not running.
*   **`crates/polydrop-ui/src/browser.rs`**: the file and folder browser.
*   **`crates/polydrop-ui/src/client.rs`**: keeps a local copy of the service's state from D-Bus.
*   **`crates/polydrop-ui/src/devices.rs`**: device list, drop targets, file picker and the visibility control.
*   **`crates/polydrop-ui/src/transfers.rs`**: requests, progress, recent files and the speed hint.
*   **`crates/polydrop-ui/src/settings.rs`**: device name, download folder, history, experimental AirDrop, and credits.

#### 7. Notchbar: existing `gnome-now-playing` repository

*   **`extension/services/polydropClient.js`** (Create): D-Bus client. Detects whether PolyDrop is installed and never blocks the shell.
*   **`extension/tabs/shareView.js`** (Create): the Share tab, with visibility, devices, transfers and requests.
*   **`extension/panel.js`** (Modify): add Share to `TABS` when PolyDrop is available.
*   **`extension/services/pillPriority.js`** (Modify): the order becomes share request, AI waiting, share transfer, AI working, media, timer.
*   **`extension/extension.js`** (Modify): draw the two new notch states and map them to the Share tab.
*   **`extension/stylesheet.css`** (Modify): styles for the tab and the progress state.
*   **`tests/pillPriority.js`** (Modify), **`tests/polydropClient.js`** (Create): cover the new order and PolyDrop being absent.
*   **`README.md`** (Modify): describe the Share tab.

#### 8. Packaging and measurement

*   **`packaging/polydropd.service`, `packaging/io.github.v4sj4n.PolyDrop.service`** (Create): the systemd user service and the D-Bus file that starts it on demand.
*   **`packaging/PolyDrop.desktop`, `packaging/icons/hicolor/`** (Create): app launcher and icon.
*   **`packaging/nautilus/polydrop.py`** (Create) [9]: the "Send with PolyDrop" action. Needs `python-nautilus` as an optional dependency.
*   **`packaging/arch/PKGBUILD`** (Create) [4]: one `polydrop` package for ARM64 and x86_64, with the programs `polydrop`, `polydropd` and `polydrop-ui`.
*   **`bench/transfer.sh`** (Create) [3]: alternates `iperf3` and PolyDrop with the same phone. Prints both speeds, their ratio, and the time from accepting to the first byte.
*   **`bench/RESULTS.md`** (Create) [1]: every measured computer, phone, software version, network band and result.

### Verification Plan

*   **Build**: `cargo build --release --workspace` on ARM64 and x86_64. The engine also needs `protoc` and the D-Bus development files.
*   **Unit tests**: `cargo test --workspace`, then `cargo test --manifest-path vendor/quickshare/Cargo.toml -p rqs_lib`. In the Notchbar repository, `make check`.
*   **Linting**: `cargo clippy --workspace --no-deps -- -D warnings`, `cargo fmt --check` and `cargo deny check licenses`. The imported engine is not linted.
*   **Speed without a network**: the engine test command above with `--release -- --ignored`, by hand before each release.
*   **Speed on the phone**: `bench/transfer.sh` with a 1 GB file, three runs each way. The median must meet goal 4's gate.
*   **Idle cost**: average CPU and peak memory of `polydropd` over 10 minutes, visible with no transfer.

| Safety test | Expected result |
|---|---|
| Filename containing `../` | Saved inside the download folder |
| Existing file with the same name | Both files kept |
| Received script or program | Saved without permission to run |
| Not enough disk space | Declined before the user is asked |
| Cancel at 50% | No file left |
| `polydropd` killed at 50% | No final-name file. The `.part` file is gone after restart |
| Phone's Wi-Fi switched off at 50% | Fails within 30 seconds, no file left |
| Wi-Fi or Bluetooth connection while hidden | Refused |
| Screen locked after accepting | Transfer completes |
| No answer for 30 seconds | Declined, state `expired` |
| 20 requests in a row from one sender | One pending, the rest declined without a notification |
| Default log after a transfer | No file names, text or codes |

**Long runs by hand**: 20 transfers each way with the Samsung, at least 19 succeeding. Then try lock, sleep, wake, a change of Wi-Fi network, and Bluetooth off. PolyDrop must be usable again after each one without a restart.

--------------------------------------------------------------------------------

*Drafted with EGM*
