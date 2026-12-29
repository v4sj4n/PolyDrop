# Phone test results

Steps: [milestone 1](../docs/designs/project-polydrop.md#milestone-1-test-steps). Build the tester with `cargo build --release` in `bench/phone-test`. `phone-test receive` and `phone-test send FILE` print a row for the transfer table.

The tests below have not been run yet. [Quick Share and AirDrop on the M5](#quick-share-and-airdrop-on-the-m5) was measured separately.

## Devices

| Computer | Wi-Fi card | System | Phone | One UI | Network band and channel |
|---|---|---|---|---|---|
| 16" M4 Pro | | | | | |
| Intel | | | | | |

## Link speed with `iperf3`

| Computer | Phone to computer, MB/s | Computer to phone, MB/s |
|---|---|---|
| | | |

## Transfers

| Computer | Program | Direction | Result | MB | Seconds | Seconds to first byte | MB/s |
|---|---|---|---|---|---|---|---|
| | | | | | | | |

## Questions

| Question | Answer |
|---|---|
| Does the computer appear in the phone's share sheet? | |
| Does the phone appear on the computer when set to everyone? | |
| Does it need a QR code? (`phone-test send --qr FILE`) | |
| With the phone's Wi-Fi off, does a photo arrive over Bluetooth? | |
| 20 photos each way: how many arrive? | |

## Decision

Build on the fork, contribute to it, adopt MultiDrop, or stop:

## AirDrop on Aurora

On 2026-12-24 the 16-inch M4 Pro (`apple,j616s`) reported BCM4388 (`14e4:4434`), `brcmfmac` with `awdl=1`, kernel `7.3.0-1-99-ARCH` and `omdrop-awdl 0.10.7-2`.

* The helper created `awdl0`. The initial probe and both probes after each of three retries reported zero completions. The helper exited with code 3. The interface had no carrier or link-local IPv6 address. Ordinary Wi-Fi stayed connected.
* A short retry through PolyDrop was cancelled during startup. The helper reported hidden afterwards. Across both tests the interface recorded 180 dropped packets, zero transmitted packets and zero carrier rises. These symptoms match the [Aurora carrier issue](https://github.com/aurora-silicon/linux/pull/8039).
* The local IPv6 test exercised Owly discovery, a rename, decline, acceptance, TLS upload and collision handling. Sending to and receiving from an iPhone remain unverified. Repeat [milestone 1b](../docs/designs/project-polydrop.md#milestone-1b-test-steps) on a kernel that brings up the link.

## Quick Share and AirDrop on the M5

A 14-inch M5 MacBook Pro (`apple,j704`) sending 100 MB to a Galaxy S25 Ultra on 2026-12-25. Seconds are from accepting on the phone.

| Protocol | Seconds | MB/s |
|---|---|---|
| Quick Share | 8.3 and 9.2 | 12.0 and 10.9 |
| AirDrop | not measured | not measured |

* Quick Share used the phone's own Wi-Fi. The 9.2-second run paused AirDrop first.
* AirDrop: three 100 MB requests came back as declined. Later the phone stopped appearing on AirDrop. A 158 KB picture did arrive.
* About 6 of those seconds are the way onto the phone's Wi-Fi. The file itself then went at up to 57 MB/s.
* A Wi-Fi scan took 16 seconds with the AirDrop radio on and 5 to 7 with it off. `omdrop-awdl 0.10.7-2` leaves it on after a session.

## Quick Share through an office router

The 16-inch M4 Pro to a Galaxy S25 Ultra on 2026-12-29, both on 5 GHz channel 40, 40 MHz wide. The app showed 11.3 MB/s partway through a 537 MB file. AirDrop was trying to start its radio during the transfer, so the network alone may be faster.

* AirDrop failed as on kernel 7.3: 140 test frames dropped, none sent, no carrier. Neither `7.4.0-aurora26` nor `7.4.0-aurora27` has the [carrier fix](https://github.com/aurora-silicon/linux/pull/8039), going by the source of both releases.

## The engines without a network

The 16-inch M4 Pro sending 1 GiB to itself on 2026-12-29, kernel `7.4.0-aurora26`, files in memory. One run each for AirDrop, three for Quick Share. This shows what the software costs, not what a phone gets.

| AirDrop file | Format | Prompt after, before | Now | Done after, before | Now |
|---|---|---|---|---|---|
| Video (random bytes) | DVZip | 3.11 s | 0.07 s | 8.71 s | 3.19 s |
| Video (random bytes) | gzip | 3.11 s | 0.01 s | 8.52 s | 2.62 s |
| Text | DVZip | 0.31 s | under 0.01 s | 2.09 s | 1.33 s |
| Text | gzip | 0.36 s | under 0.01 s | 2.30 s | 1.47 s |

* AirDrop used to compress everything on one core before it asked. Now it asks first, sends packed files without compressing them, and compresses the rest on several cores meanwhile.
* The Quick Share engine moves 800 MB/s, against the 57 MB/s measured to a phone. Its limit is the link and the seconds it takes to get onto the phone's Wi-Fi.
* `tcp_bbr` was not loaded on this computer, so Quick Share was sending with the kernel's default, CUBIC.

Repeat with `cargo test --release -p polydropd loopback_speed -- --ignored --nocapture`, and the same in `vendor/quickshare` with `-p rqs_lib`.

## Fastest transfers to a Galaxy S25 Ultra

The 16-inch M4 Pro sending 512 MiB of random data on 2026-12-29, kernel `7.4.0-aurora27`, in an office with many other devices. Seconds are from accepting on the phone.

| Protocol | Way | Seconds | MB/s |
|---|---|---|---|
| Quick Share | Office router, 5 GHz channel 40 | 31.9 and 32.5 | 16.9 and 16.6 |
| Quick Share | The phone's own Wi-Fi | 7.8, 9.7, 11.3, 11.8, 13.5, 13.6 | 68.8, 55.3, 47.4, 45.7, 39.8, 39.6 |
| AirDrop | Before | failed at about a third | about 1.3 |
| AirDrop | Now, bench tool | 23.0, 24.3, 24.6 | 23.3, 22.1, 21.9 |
| AirDrop | Now, through `polydropd` | 23.3 | 23.1 |

Not every attempt worked. One Quick Share send timed out before it was accepted. One AirDrop send was never answered. Another stopped right after acceptance and failed 30 seconds later; two sends since the fix below, of 512 and 128 MiB, both arrived. That is too few to call it reliable.

What made AirDrop faster, measured with 64 MiB:

| Change | MB/s |
|---|---|
| `election-metric` 600 instead of 100, so that the Mac sets the time | 5.2 and 5.3, against stalls of up to 28 s |
| 11 of 16 time slots on channel 149 instead of 4 | 9.1 |
| 14 of 16 | 20.7 |

* The S25 Ultra moves data on channel 149 only. Omdrop spends 11 slots on the router's channel by default.
* 14 slots cost the router its share: a ping took 239 ms during a transfer, against 8 ms before. So PolyDrop switches when data flows and back when it ends. Fixed splits in between gave a ping of 30 ms with 8 slots, 67 ms with 11, 89 ms with 12 and 148 ms with 13.
* In the send that stopped, the phone's packets arrived but the Mac's did not. TCP doubled its wait between retries to 24 seconds. Now it retries every second, and the radio returns to its normal schedule after 1.5 seconds without data.
* The phone was off its own Wi-Fi for about 30 seconds around a 512 MiB transfer, and back 2 to 6 seconds after the end. The Bluetooth signal that wakes AirDrop causes this, not the radio.
