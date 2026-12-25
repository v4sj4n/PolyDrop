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
