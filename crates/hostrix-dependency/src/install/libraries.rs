//! The libraries a runtime asks of the server, beyond those every
//! distribution has.
//!
//! Node.js asks for libatomic from its version 25, and neither Debian nor
//! Red Hat has it at first: there, the newest version that starts is chosen,
//! and a project that asks for a later one is told what to install.

use std::path::Path;

use crate::{Runtime, Version};

/// What Node.js asks for, from [`NEEDS_ATOMIC`].
pub const ATOMIC: &str = "libatomic.so.1";

/// The first version of Node.js that asks for it.
const NEEDS_ATOMIC: u64 = 25;

/// The library `version` of `runtime` asks for, that not every server has.
pub fn asked_by(runtime: Runtime, version: &Version) -> Option<&'static str> {
    (runtime == Runtime::Node && version.major >= NEEDS_ATOMIC).then_some(ATOMIC)
}

/// Whether the server whose root is `root` has the library `name`.
pub fn has(root: &Path, name: &str) -> bool {
    let folder = |parent: &str| root.join(parent);
    let of_debian = |parent: &str| {
        ["x86_64-linux-gnu", "aarch64-linux-gnu"].map(|arch| root.join(parent).join(arch))
    };
    [
        folder("usr/lib"),
        folder("usr/lib64"),
        folder("lib"),
        folder("lib64"),
        folder("usr/local/lib"),
        folder("usr/local/lib64"),
    ]
    .into_iter()
    .chain(of_debian("usr/lib"))
    .chain(of_debian("lib"))
    .any(|folder| folder.join(name).exists())
}

/// How to install `name`, by the distributions.
pub fn how(name: &str) -> String {
    if name == ATOMIC {
        "`apt install libatomic1` on Debian and Ubuntu, `dnf install libatomic` on Red Hat and Fedora"
            .to_owned()
    } else {
        format!("the package that has {name}")
    }
}
