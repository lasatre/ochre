use thiserror::Error;

/// Errors produced by [`Terminal`](crate::Terminal).
#[derive(Debug, Error)]
pub enum TerminalError {
    #[error("failed to open a pty: {message}")]
    OpenPty { message: String },

    #[error("failed to spawn shell `{shell}`: {message}")]
    Spawn { shell: String, message: String },

    #[error("failed to write to the terminal: {message}")]
    Write { message: String },

    #[error("failed to resize the terminal: {message}")]
    Resize { message: String },
}

fn describe(error: &(dyn std::error::Error + 'static)) -> String {
    // portable-pty reports through anyhow::Error; flatten the cause chain into one string.
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

impl TerminalError {
    pub(crate) fn open_pty(error: &(dyn std::error::Error + 'static)) -> Self {
        Self::OpenPty {
            message: describe(error),
        }
    }

    pub(crate) fn spawn(shell: &str, error: &(dyn std::error::Error + 'static)) -> Self {
        Self::Spawn {
            shell: shell.to_owned(),
            message: describe(error),
        }
    }

    pub(crate) fn write(error: &(dyn std::error::Error + 'static)) -> Self {
        Self::Write {
            message: describe(error),
        }
    }

    pub(crate) fn resize(error: &(dyn std::error::Error + 'static)) -> Self {
        Self::Resize {
            message: describe(error),
        }
    }
}
