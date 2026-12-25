#[derive(Debug)]
pub enum AppError {
    NotAnError,
    /// The peer's own hotspot could not be used; the send can start again over
    /// the network both sides are on.
    NoDirectLink,
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAnError => write!(f, "not an error"),
            Self::NoDirectLink => write!(f, "could not use the peer's hotspot"),
        }
    }
}
