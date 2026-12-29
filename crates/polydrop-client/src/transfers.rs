//! What to say about a transfer.

use polydrop_dbus::{Transfer, TransferState};

pub fn size(bytes: u64) -> String {
    let bytes = bytes as f64;
    if bytes >= 1e9 {
        format!("{:.2} GB", bytes / 1e9)
    } else if bytes >= 1e6 {
        format!("{:.1} MB", bytes / 1e6)
    } else {
        format!("{:.0} KB", (bytes / 1e3).ceil())
    }
}

/// One line that says what is going on and what to do about it.
pub fn status(t: &Transfer, speed: Option<u64>) -> String {
    let device = &t.device;
    match (t.state(), t.is_incoming()) {
        (TransferState::Waiting, true) => {
            format!("{device} wants to send {}.", size(t.size))
        }
        (TransferState::Waiting, false) => format!("Accept on {device}."),
        (TransferState::Transferring, _) => {
            if t.size > 0 && t.done >= t.size && !t.is_incoming() {
                return format!("Waiting for {device} to confirm receipt…");
            }
            if t.done == 0
                && let Some(route) = &t.hint
            {
                return route.clone();
            }
            let mut line = format!("{} of {}", size(t.done), size(t.size));
            if let Some(speed) = speed.filter(|s| *s > 0) {
                line += &format!(", {}/s", size(speed));
            }
            if let Some(route) = &t.hint {
                line += " · ";
                line += route;
            }
            line
        }
        (TransferState::Completed, true) => format!("Received from {device}, {}.", size(t.size)),
        (TransferState::Completed, false) => format!("Sent to {device}, {}.", size(t.size)),
        (state, _) => t.hint.clone().unwrap_or_else(|| {
            match state {
                TransferState::Declined => "Declined.",
                TransferState::Cancelled => "Cancelled.",
                TransferState::Expired => "Request expired.",
                _ => "It did not work. Try again.",
            }
            .into()
        }),
    }
}

pub fn comparison_code(t: &Transfer) -> Option<&str> {
    if t.state() == TransferState::Waiting {
        t.code.as_deref()
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_read_well() {
        assert_eq!(size(0), "0 KB");
        assert_eq!(size(1), "1 KB");
        assert_eq!(size(2_500_000), "2.5 MB");
        assert_eq!(size(1_500_000_000), "1.50 GB");
    }

    #[test]
    fn a_request_shows_the_code_to_compare() {
        let t = Transfer {
            direction: "incoming".into(),
            device: "Galaxy".into(),
            state: "waiting".into(),
            size: 1_000_000,
            code: Some("1234".into()),
            ..Default::default()
        };
        assert_eq!(status(&t, None), "Galaxy wants to send 1.0 MB.");
        assert_eq!(comparison_code(&t), Some("1234"));
        let mut outgoing = t;
        outgoing.direction = "outgoing".into();
        assert_eq!(comparison_code(&outgoing), Some("1234"));
        outgoing.state = "transferring".into();
        assert_eq!(comparison_code(&outgoing), None);
    }

    #[test]
    fn a_slow_transfer_does_not_imply_a_hotspot_switch() {
        let mut t = Transfer {
            direction: "outgoing".into(),
            state: "transferring".into(),
            size: 100_000_000,
            hint: Some("Joining phone hotspot…".into()),
            ..Default::default()
        };
        assert_eq!(status(&t, None), "Joining phone hotspot…");
        t.hint = Some("Encrypted LAN".into());
        t.done = 1_000_000;
        assert_eq!(
            status(&t, Some(150_000)),
            "1.0 MB of 100.0 MB, 150 KB/s · Encrypted LAN"
        );
        t.hint = None;
        assert_eq!(status(&t, Some(150_000)), "1.0 MB of 100.0 MB, 150 KB/s");
    }

    #[test]
    fn written_bytes_are_not_confirmation() {
        let t = Transfer {
            direction: "outgoing".into(),
            state: "transferring".into(),
            size: 42,
            done: 42,
            device: "Phone".into(),
            ..Default::default()
        };
        assert_eq!(
            status(&t, Some(12)),
            "Waiting for Phone to confirm receipt…"
        );
    }

    #[test]
    fn a_failure_shows_its_reason() {
        let t = Transfer {
            state: "failed".into(),
            hint: Some("The connection was lost.".into()),
            ..Default::default()
        };
        assert_eq!(status(&t, None), "The connection was lost.");
    }
}
