# Phone test results

Steps: [milestone 1](../docs/designs/project-polydrop.md#milestone-1-test-steps). Build the tester with `cargo build --release` in `bench/phone-test`. `phone-test receive` and `phone-test send FILE` print a row for the transfer table.

No phone has been tested yet.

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
