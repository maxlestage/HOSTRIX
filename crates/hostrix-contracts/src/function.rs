//! A function: a WebAssembly component that answers HTTP requests
//! (`wasi:http/proxy`, WASI 0.2), whatever the language it was written in.
//!
//! HOSTRIX deploys it like any application; only what runs differs: the
//! program of HOSTRIX itself, asked to host the component
//! ([`FunctionSpec::command`]), each request in an instance of its own.
//! A [`FunctionSpec`] is what the manifest says and what the host is told.

use serde::{Deserialize, Serialize};

use hostrix_core::error::{HostrixError, HostrixResult};

/// The variable naming the program of HOSTRIX that hosts functions, given to
/// each instance by the machine that runs it.
pub const HOST_VARIABLE: &str = "HOSTRIX_FUNCTIONS";

/// The first argument asking a program of HOSTRIX to host a function.
pub const HOST_MODE: &str = "function";

/// The most memory a request may be given, in MiB: what a component can
/// address.
pub const MAX_MEMORY_MIB: u32 = 4096;

/// The longest a request may take, in seconds.
pub const MAX_TIMEOUT_SECS: u32 = 3600;

/// How a function is hosted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionSpec {
    /// The component, relative to the artifact.
    pub file: String,
    /// The memory a request may use, in MiB.
    pub memory_mib: u32,
    /// The time a request may take, in seconds.
    pub timeout_secs: u32,
    /// How many requests are answered at once; the others wait.
    pub concurrency: u16,
    /// What it may call over HTTP: `api.example.com`, `*.example.com`, or `*`
    /// for anything. Nothing by default.
    pub outbound: Vec<String>,
}

impl FunctionSpec {
    /// The function of `file`, with the limits by default: 128 MiB, 30
    /// seconds, 64 requests at once, nothing to call.
    pub fn new(file: impl Into<String>) -> Self {
        FunctionSpec {
            file: file.into(),
            memory_mib: 128,
            timeout_secs: 30,
            concurrency: 64,
            outbound: Vec::new(),
        }
    }

    /// Refuses what cannot be hosted.
    pub fn check(&self) -> HostrixResult<()> {
        let inside = |file: &str| {
            !file.is_empty()
                && !file.starts_with(['/', '-'])
                && !file.contains(['\0', '\n', '\r'])
                && !file.split('/').any(|part| part == "..")
        };
        if !inside(&self.file) {
            return Err(HostrixError::invalid(format!(
                "function.file: {:?} is not a file of the project",
                self.file
            )));
        }
        for (field, value, most) in [
            ("memory_mib", self.memory_mib, MAX_MEMORY_MIB),
            ("timeout_secs", self.timeout_secs, MAX_TIMEOUT_SECS),
            ("concurrency", self.concurrency.into(), u32::from(u16::MAX)),
        ] {
            if value == 0 || value > most {
                return Err(HostrixError::invalid(format!(
                    "function.{field} goes from 1 to {most}"
                )));
            }
        }
        for host in &self.outbound {
            let name = host.strip_prefix("*.").unwrap_or(host);
            let named = !name.is_empty()
                && name.chars().all(|c| {
                    c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | ':' | '[' | ']')
                });
            if host != "*" && !named {
                return Err(HostrixError::invalid(format!(
                    "function.outbound: {host:?} is not a host (`api.example.com`, \
                     `*.example.com` or `*`)"
                )));
            }
        }
        Ok(())
    }

    /// Whether it may call `host` (`api.example.com`, with `:8080` when the
    /// port is not the one of the protocol). A port is reached only when it
    /// is written; `*` reaches all.
    pub fn may_call(&self, host: &str) -> bool {
        let host = host.to_ascii_lowercase();
        self.outbound.iter().any(|allowed| {
            let allowed = allowed.to_ascii_lowercase();
            match allowed.strip_prefix('*') {
                Some("") => true,
                Some(end) => host.len() > end.len() && host.ends_with(end),
                None => host == allowed,
            }
        })
    }

    /// The command that starts it, for a shell.
    pub fn command(&self) -> String {
        let quoted = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
        let mut command = format!(
            "exec \"${{{HOST_VARIABLE}:-hostrixd}}\" {HOST_MODE} {} --memory-mib {} \
             --timeout-secs {} --concurrency {}",
            quoted(&self.file),
            self.memory_mib,
            self.timeout_secs,
            self.concurrency
        );
        if !self.outbound.is_empty() {
            command.push_str(" --outbound ");
            command.push_str(&quoted(&self.outbound.join(",")));
        }
        command
    }

    /// Reads what [`Self::command`] wrote after [`HOST_MODE`].
    pub fn parse(arguments: impl IntoIterator<Item = String>) -> HostrixResult<Self> {
        let mut arguments = arguments.into_iter();
        let file = arguments
            .next()
            .ok_or_else(|| HostrixError::invalid("which component? FILE is missing"))?;
        let mut spec = FunctionSpec::new(file);
        while let Some(name) = arguments.next() {
            let value = arguments
                .next()
                .ok_or_else(|| HostrixError::invalid(format!("{name} needs a value")))?;
            let number = || {
                value
                    .parse::<u32>()
                    .map_err(|_| HostrixError::invalid(format!("{name}: {value:?} is no number")))
            };
            match name.as_str() {
                "--memory-mib" => spec.memory_mib = number()?,
                "--timeout-secs" => spec.timeout_secs = number()?,
                "--concurrency" => {
                    spec.concurrency = u16::try_from(number()?).map_err(|_| {
                        HostrixError::invalid(format!("{name}: {value} is too much"))
                    })?;
                }
                "--outbound" => {
                    spec.outbound = value
                        .split(',')
                        .map(|host| host.trim().to_owned())
                        .filter(|host| !host.is_empty())
                        .collect();
                }
                _ => return Err(HostrixError::invalid(format!("{name}: unknown"))),
            }
        }
        spec.check()?;
        Ok(spec)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_host_reads_what_the_plan_wrote() {
        let mut spec = FunctionSpec::new("it's here/app.wasm");
        spec.memory_mib = 64;
        spec.outbound = vec!["api.example.com".into(), "*.internal".into()];
        let command = spec.command();
        assert!(
            command.starts_with("exec \"${HOSTRIX_FUNCTIONS:-hostrixd}\" function "),
            "{command}"
        );
        // As a shell splits it.
        let said = std::process::Command::new("sh")
            .env(HOST_VARIABLE, "printf")
            .arg("-c")
            .arg(command.replace(" function ", " '%s\\n' function "))
            .output()
            .unwrap();
        let words = String::from_utf8(said.stdout).unwrap();
        let mut words = words.lines().map(str::to_owned);
        assert_eq!(words.next().as_deref(), Some(HOST_MODE));
        assert_eq!(FunctionSpec::parse(words).unwrap(), spec);
    }

    #[test]
    fn what_cannot_be_hosted_is_refused() {
        for file in ["", "/etc/passwd", "../x.wasm", "-v", "a\nb"] {
            assert!(FunctionSpec::new(file).check().is_err(), "{file:?}");
        }
        let parse = |words: &str| FunctionSpec::parse(words.split(' ').map(str::to_owned));
        assert!(parse("app.wasm --memory-mib 0").is_err());
        assert!(parse("app.wasm --memory-mib 5000").is_err());
        assert!(parse("app.wasm --timeout-secs soon").is_err());
        assert!(parse("app.wasm --concurrency").is_err());
        assert!(parse("app.wasm --root yes").is_err());
        assert!(parse("app.wasm --outbound a/b").is_err());
        assert!(parse("app.wasm --timeout-secs 5").is_ok());
    }

    #[test]
    fn it_calls_only_what_is_written() {
        let mut spec = FunctionSpec::new("app.wasm");
        assert!(!spec.may_call("api.example.com"));
        spec.outbound = vec!["api.example.com".into(), "*.internal".into()];
        assert!(spec.may_call("API.example.com"));
        assert!(spec.may_call("shop.internal"));
        assert!(!spec.may_call(".internal"));
        assert!(!spec.may_call("example.com"));
        assert!(!spec.may_call("api.example.com:8080"));
        assert!(!spec.may_call("api.example.com.evil.org"));
        spec.outbound = vec!["*".into()];
        assert!(spec.may_call("anything:81"));
    }
}
