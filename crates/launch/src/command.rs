use std::fmt;

use session::Command;

pub const COMMAND_ENV: &str = "SPECULA_COMMAND";

#[derive(Debug, PartialEq, Eq)]
pub struct EmptyCommand;

impl fmt::Display for EmptyCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "environment variable {COMMAND_ENV} is empty\nhint: set it to a command for the shell (for example, htop) or unset it"
        )
    }
}

impl std::error::Error for EmptyCommand {}

/// Returns the login shell when unset.
/// When set, passes the value to the login shell's `-c`. An empty string is `Err`.
pub fn parse_command(value: Option<&str>) -> Result<Command, EmptyCommand> {
    match value {
        None => Ok(Command::default_shell()),
        Some("") => Err(EmptyCommand),
        Some(script) => Ok(Command::default_shell().arg("-c").arg(script)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Summary: When unset, the login shell is started as is.
    #[test]
    fn unset_starts_default_shell() {
        // Act & Assert: Passing None gives the login shell's Command.
        assert_eq!(parse_command(None), Ok(Command::default_shell()));
    }

    // Summary: The value becomes the argument of the login shell's -c.
    #[test]
    fn value_is_passed_to_shell_dash_c() {
        // Act: Pass a value that contains spaces.
        let command = parse_command(Some("printf 'a b'; sleep 1")).unwrap();

        // Assert: The arguments are -l, -c, and the value in that order, and TERM and COLORTERM are
        // the same as the login shell's.
        let shell = Command::default_shell();
        assert_eq!(command.program, shell.program);
        assert_eq!(command.args, ["-l", "-c", "printf 'a b'; sleep 1"]);
        assert_eq!(command.env, shell.env);
    }

    // Summary: An empty value is an error, not ignored.
    #[test]
    fn empty_value_is_error() {
        // Act: Pass an empty string.
        let result = parse_command(Some(""));

        // Assert: It is an error that contains the variable name.
        let error = result.unwrap_err();
        assert!(error.to_string().contains(COMMAND_ENV));
    }

    // Summary: The error is written in English as a cause line and a hint line.
    #[test]
    fn error_is_in_english() {
        // Act & Assert: The text is the cause and the hint.
        assert_eq!(
            EmptyCommand.to_string(),
            "environment variable SPECULA_COMMAND is empty\nhint: set it to a command for the shell (for example, htop) or unset it"
        );
    }
}
