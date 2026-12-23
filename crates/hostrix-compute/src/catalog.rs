//! The images machines are made from: those of the distributions, as they
//! publish them for the clouds, and those the installation adds.
//!
//! HOSTRIX hosts none. Each is fetched from its publisher over HTTPS and
//! checked against the checksum it publishes, before a machine reads it.

use hostrix_contracts::cloud::{Checksum, Image};
use hostrix_contracts::prelude::*;

/// The images, for every processor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Catalog(Vec<Image>);

/// A distribution, on its two processors: the folder and the file say `{}`
/// where the name of the processor goes.
struct Published {
    name: &'static str,
    title: &'static str,
    user: &'static str,
    file: &'static str,
    sums: &'static str,
    /// The name of x86_64 and of aarch64 there; none: not made for it.
    archs: [Option<&'static str>; 2],
    memory: u64,
    disk: u64,
}

const DEBIAN: [Option<&str>; 2] = [Some("amd64"), Some("arm64")];
const FEDORA: [Option<&str>; 2] = [Some("x86_64"), Some("aarch64")];

const PUBLISHED: &[Published] = &[
    Published {
        name: "debian-13",
        title: "Debian 13",
        user: "debian",
        file: "https://cloud.debian.org/images/cloud/trixie/latest/debian-13-genericcloud-{}.qcow2",
        sums: "SHA512SUMS",
        archs: DEBIAN,
        memory: 256,
        disk: 3 * 1024,
    },
    Published {
        name: "debian-12",
        title: "Debian 12",
        user: "debian",
        file: "https://cloud.debian.org/images/cloud/bookworm/latest/debian-12-genericcloud-{}.qcow2",
        sums: "SHA512SUMS",
        archs: DEBIAN,
        memory: 256,
        disk: 3 * 1024,
    },
    Published {
        name: "ubuntu-26.04",
        title: "Ubuntu 26.04 LTS",
        user: "ubuntu",
        file: "https://cloud-images.ubuntu.com/releases/resolute/release/ubuntu-26.04-server-cloudimg-{}.img",
        sums: "SHA256SUMS",
        archs: DEBIAN,
        memory: 1024,
        disk: 4 * 1024,
    },
    Published {
        name: "ubuntu-24.04",
        title: "Ubuntu 24.04 LTS",
        user: "ubuntu",
        file: "https://cloud-images.ubuntu.com/releases/noble/release/ubuntu-24.04-server-cloudimg-{}.img",
        sums: "SHA256SUMS",
        archs: DEBIAN,
        memory: 512,
        disk: 4 * 1024,
    },
    Published {
        name: "almalinux-10",
        title: "AlmaLinux 10",
        user: "almalinux",
        file: "https://repo.almalinux.org/almalinux/10/cloud/{}/images/AlmaLinux-10-GenericCloud-latest.{}.qcow2",
        sums: "CHECKSUM",
        archs: FEDORA,
        memory: 1024,
        disk: 10 * 1024,
    },
    Published {
        name: "almalinux-9",
        title: "AlmaLinux 9",
        user: "almalinux",
        file: "https://repo.almalinux.org/almalinux/9/cloud/{}/images/AlmaLinux-9-GenericCloud-latest.{}.qcow2",
        sums: "CHECKSUM",
        archs: FEDORA,
        memory: 1024,
        disk: 10 * 1024,
    },
    Published {
        name: "rocky-10",
        title: "Rocky Linux 10",
        user: "rocky",
        file: "https://dl.rockylinux.org/pub/rocky/10/images/{}/Rocky-10-GenericCloud-Base.latest.{}.qcow2",
        sums: "CHECKSUM",
        archs: FEDORA,
        memory: 1024,
        disk: 10 * 1024,
    },
    Published {
        name: "arch",
        title: "Arch Linux",
        user: "arch",
        file: "https://geo.mirror.pkgbuild.com/images/latest/Arch-Linux-{}-cloudimg.qcow2",
        sums: "Arch-Linux-x86_64-cloudimg.qcow2.SHA256",
        archs: [Some("x86_64"), None],
        memory: 512,
        disk: 40 * 1024,
    },
];

impl Default for Catalog {
    fn default() -> Self {
        let mut images = Vec::new();
        for published in PUBLISHED {
            for (arch, theirs) in ["x86_64", "aarch64"].into_iter().zip(published.archs) {
                let Some(theirs) = theirs else { continue };
                let url = published.file.replace("{}", theirs);
                let folder = url.rsplit_once('/').map_or("", |(folder, _)| folder);
                images.push(Image {
                    name: published.name.to_owned(),
                    title: published.title.to_owned(),
                    arch: arch.to_owned(),
                    checksum: Checksum::Listed(format!("{folder}/{}", published.sums)),
                    url,
                    user: published.user.to_owned(),
                    min_memory_mib: published.memory,
                    min_disk_mib: published.disk,
                });
            }
        }
        Self(images)
    }
}

impl Catalog {
    /// The same, with `image`; in place of the one that has its name, for
    /// the same processor.
    pub fn with(mut self, image: Image) -> HostrixResult<Self> {
        check(&image)?;
        self.0
            .retain(|i| i.name != image.name || i.arch != image.arch);
        self.0.push(image);
        Ok(self)
    }

    /// Every image.
    pub fn all(&self) -> &[Image] {
        &self.0
    }

    /// The images named `name`, one for each processor.
    pub fn named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Image> {
        self.0.iter().filter(move |i| i.name == name)
    }

    /// The image `name` for `arch`.
    pub fn find(&self, name: &str, arch: &str) -> HostrixResult<&Image> {
        self.0
            .iter()
            .find(|i| i.name == name && i.arch == arch)
            .ok_or_else(|| HostrixError::not_found("image", format!("{name} ({arch})")))
    }
}

fn check(image: &Image) -> HostrixResult<()> {
    let refused = |why: &str| {
        Err(HostrixError::invalid(format!(
            "the image `{}`: {why}",
            image.name
        )))
    };
    let word = |s: &str| {
        (1..=64).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-._".contains(&b))
            && s.starts_with(|c: char| c.is_ascii_alphanumeric())
    };
    if !word(&image.name) {
        return refused("its name has lower-case letters, digits, dots and dashes");
    }
    if !word(&image.user) {
        return refused("its user is not one");
    }
    if !["x86_64", "aarch64"].contains(&image.arch.as_str()) {
        return refused("its processor is x86_64 or aarch64");
    }
    let hex = |s: &str, length| s.len() == length && s.bytes().all(|b| b.is_ascii_hexdigit());
    let listed = match &image.checksum {
        Checksum::Sha256(sum) if !hex(sum, 64) => return refused("its SHA-256 is not one"),
        Checksum::Sha512(sum) if !hex(sum, 128) => return refused("its SHA-512 is not one"),
        Checksum::Listed(url) => Some(url),
        _ => None,
    };
    // A list that comes over HTTP proves nothing; what is pinned may come
    // from anywhere.
    let web = |url: &str| url.starts_with("https://") || url.starts_with("http://");
    if !web(&image.url) || listed.is_some_and(|url| !url.starts_with("https://")) {
        return refused("its address is in http(s), that of its checksums in https");
    }
    Ok(())
}
