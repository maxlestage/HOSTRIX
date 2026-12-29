//! The libraries a runtime asks of the server, beyond those every
//! distribution has.
//!
//! Node.js asks for libatomic from its version 25, and neither Debian nor
//! Red Hat has it at first: there, the newest version that starts is chosen,
//! and a project that asks for a later one is told what to install.

use std::path::Path;

use crate::{Runtime, Version};

/// What Node.js asks for, from its version 25.
pub const ATOMIC: &str = "libatomic.so.1";

/// The first version of Node.js that asks for it.
const NEEDS_ATOMIC: u64 = 25;

/// The library `version` of `runtime` asks for, that not every server has.
pub fn asked_by(runtime: Runtime, version: &Version) -> Option<&'static str> {
    (runtime == Runtime::Node && version.major >= NEEDS_ATOMIC).then_some(ATOMIC)
}

/// What .NET writes dates, numbers and names of every language with; the end
/// of its name is its version.
pub const ICU: &str = "libicuuc.so.";

/// What Rust asks of the server besides itself.
pub const LINKS: &str = "a C compiler links its programs: `apt install gcc libc6-dev` on Debian \
                         and Ubuntu, `dnf install gcc` on Red Hat and Fedora";

/// Whether the server whose root is `root` links programs.
pub fn links(root: &Path) -> bool {
    ["usr/bin/cc", "usr/local/bin/cc"]
        .iter()
        .any(|cc| root.join(cc).exists())
}

/// Whether the server whose root is `root` has the library `name` (whatever
/// its version when it ends with a dot).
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
    .any(|folder| {
        if !name.ends_with('.') {
            return folder.join(name).exists();
        }
        let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
        files
            .into_iter()
            .any(|file| file.file_name().to_string_lossy().starts_with(name))
    })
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
