#[derive(Debug, thiserror::Error)]
pub enum Errors {
    #[error("No response from stdin")]
    NoStdinResponse,
    #[error("Sixel error: {0}")]
    Sixel(#[from] icy_sixel::SixelError),
    #[error("Io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("PNG error: {0}")]
    Png(#[from] png::EncodingError),
}

#[cfg(not(windows))]
impl From<rustix::io::Errno> for Errors {
    fn from(errno: rustix::io::Errno) -> Self {
        Errors::Io(errno.into())
    }
}
