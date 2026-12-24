//! WebAssembly components already compiled: a `.wasm` file at the root of
//! the project, whatever the language it was written in.
//!
//! A component (WASI 0.2) says what it is in its first bytes; a module, as
//! the pages of web sites load, is none. HOSTRIX hosts it as a function: it
//! answers the HTTP requests it is given.

use std::io::Read as _;
use std::path::Path;

use hostrix_contracts::model::{Detection, Stack};
use hostrix_contracts::prelude::HostrixResult;

use crate::{Finding, Hints, files_ending};

/// The first bytes of a component: `\0asm`, version 13, layer 1.
const COMPONENT: [u8; 8] = [0, b'a', b's', b'm', 0x0d, 0, 1, 0];

fn is_component(path: &Path) -> bool {
    let mut first = [0; 8];
    std::fs::File::open(path).is_ok_and(|mut file| file.read_exact(&mut first).is_ok())
        && first == COMPONENT
}

/// Looks at the project in `dir`.
pub fn detect(dir: &Path) -> HostrixResult<Option<Finding>> {
    let mut components = files_ending(dir, ".wasm");
    components.retain(|name| is_component(&dir.join(name)));
    let (function, confidence, reason) = match components.as_slice() {
        [] => return Ok(None),
        [only] => (
            Some(only.clone()),
            90,
            format!("{only}: a WebAssembly component"),
        ),
        several => (
            None,
            50,
            format!(
                "several WebAssembly components ({}): choose one with function.file in \
                 hostrix.toml",
                several.join(", ")
            ),
        ),
    };
    Ok(Some(Finding {
        detection: Detection {
            stack: Stack::Wasm,
            framework: None,
            confidence,
            reasons: vec![reason],
        },
        hints: Hints {
            output: function.clone(),
            function,
            ..Hints::default()
        },
    }))
}
