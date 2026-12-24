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
