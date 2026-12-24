//! What a machine reads at its first start: a small read-only disk with its
//! name, its keys and its script, as cloud-init expects it (NoCloud, the
//! volume `cidata`).
//!
//! The disk is an ISO 9660 of one folder, written here: no tool to install.

use base64::Engine as _;
use hostrix_contracts::cloud::{MachinePlan, private_mac};
use hostrix_contracts::prelude::InstanceId;

const SECTOR: usize = 2048;

/// Beside what its owner gives. The names are asked first to the private
/// network, which knows those of the outside too: NetworkManager would begin
/// with the card that goes out, whose servers say that `db.internal` does not
/// exist.
const NAMES: &str = "#cloud-boothook
#!/bin/sh
f=/etc/NetworkManager/conf.d/50-private-names.conf
if [ -d /etc/NetworkManager/conf.d ] && [ ! -e $f ]; then
  printf '[connection-private-names]\nmatch-device=interface-name:private\nipv4.dns-priority=10\n' > $f
  systemctl reload NetworkManager
  nmcli device reapply private
fi
exit 0
";

/// The disk of the first start of `plan`.
pub fn disk(plan: &MachinePlan) -> Vec<u8> {
    // JSON is YAML: nothing in a key or a name can add a line.
    let meta = serde_json::json!({
        "instance-id": plan.id.to_string(),
        "local-hostname": plan.name,
        "public-keys": plan.keys,
    });
    let user = if plan.setup.is_empty() {
        "#cloud-config\n{}\n"
    } else {
        &plan.setup
    };
    // Both cards are known from the first start, that the second is plugged
    // or not: a network joined later, the machine asks it for its address.
    let card = |name: &str, mac: [u8; 6], more: serde_json::Value| {
        let mut card = serde_json::json!({
            "match": { "macaddress": told(mac) },
            "set-name": name,
            "dhcp4": true,
        });
        if let (Some(card), serde_json::Value::Object(more)) = (card.as_object_mut(), more) {
            card.extend(more);
        }
        card
    };
    let network = serde_json::json!({
        "version": 2,
        "ethernets": {
            "public": card("public", public_mac(plan.id), serde_json::json!({ "dhcp6": true })),
            "private": card("private", private_mac(plan.id), serde_json::json!({
                "optional": true,
                "dhcp4-overrides": { "use-domains": "true" },
            })),
        },
    });
    iso(&[
        ("META-DATA", meta.to_string().as_bytes()),
        ("NETWORK-CONFIG", network.to_string().as_bytes()),
        ("USER-DATA", user.as_bytes()),
        ("VENDOR-DATA", NAMES.as_bytes()),
    ])
}

/// The card of a machine that goes out, the same for ever.
pub(crate) fn public_mac(id: InstanceId) -> [u8; 6] {
    let tail = id.as_uuid().as_bytes();
    [0x52, 0x54, 0, tail[13], tail[14], tail[15]]
}

/// The address of a card, as it is written.
pub(crate) fn told(mac: [u8; 6]) -> String {
    mac.map(|byte| format!("{byte:02x}")).join(":")
}

/// The same in one text, for the providers of servers that take only one:
/// the user of the image and its keys, then the script, as cloud-init reads
/// several (MIME).
pub fn user_data(plan: &MachinePlan) -> String {
    let user = serde_json::json!({
        "name": plan.image.user,
        "sudo": "ALL=(ALL) NOPASSWD:ALL",
        "shell": "/bin/bash",
        "lock_passwd": true,
        "ssh_authorized_keys": plan.keys,
    });
    let ours = serde_json::json!({
        "hostname": plan.name,
        "users": [user],
        "ssh_pwauth": false,
        "disable_root": true,
    });
    let ours = format!("#cloud-config\n{ours}\n");
    let kind = if plan.setup.starts_with("#!") {
        "x-shellscript"
    } else {
        "cloud-config"
    };
    // Nobody knew the identifier when the script was written.
    let end = format!("--{}", plan.id);
    let mut text = format!(
        "Content-Type: multipart/mixed; boundary=\"{}\"\nMIME-Version: 1.0\n\n",
        plan.id
    );
    for (kind, part) in [("cloud-config", ours.as_str()), (kind, &plan.setup)] {
        if part.is_empty() {
            continue;
        }
        // The lists of theirs are added to ours: their users beside this one.
        text.push_str(&format!(
            "{end}\nContent-Type: text/{kind}; charset=\"utf-8\"\nMIME-Version: 1.0\n\
             Content-Transfer-Encoding: base64\n\
             Merge-Type: list(append)+dict(recurse_array,no_replace)+str()\n\n"
        ));
        let part = base64::engine::general_purpose::STANDARD.encode(part);
        for line in part.as_bytes().chunks(76) {
            text.push_str(&String::from_utf8_lossy(line));
            text.push('\n');
        }
        text.push('\n');
    }
    text + &end + "--\n"
}

/// A number, in both orders, as the format has them.
fn both32(n: usize) -> Vec<u8> {
    let n = u32::try_from(n).unwrap_or(u32::MAX);
    [n.to_le_bytes(), n.to_be_bytes()].concat()
}

fn both16(n: u16) -> Vec<u8> {
    [n.to_le_bytes(), n.to_be_bytes()].concat()
}

/// The entry of a file or a folder, in its folder.
fn entry(name: &[u8], sector: usize, length: usize, folder: bool) -> Vec<u8> {
    let mut e = vec![0, 0];
    e.extend(both32(sector));
    e.extend(both32(length));
    // Its date: 2026-01-01, the same for all.
    e.extend([126, 1, 1, 0, 0, 0, 0]);
    e.extend([if folder { 2 } else { 0 }, 0, 0]);
    e.extend(both16(1));
    e.push(u8::try_from(name.len()).unwrap_or(u8::MAX));
    e.extend(name);
    if e.len() % 2 == 1 {
        e.push(0);
    }
    e[0] = u8::try_from(e.len()).unwrap_or(u8::MAX);
    e
}

fn padded(text: &str, length: usize) -> Vec<u8> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.resize(length, b' ');
    bytes
}

fn fill(mut bytes: Vec<u8>) -> Vec<u8> {
    let sectors = bytes.len().div_ceil(SECTOR).max(1);
    bytes.resize(sectors * SECTOR, 0);
    bytes
}

fn iso(files: &[(&str, &[u8])]) -> Vec<u8> {
    const ROOT: usize = 20;
    let mut at = ROOT + 1;
    let mut folder = entry(&[0], ROOT, SECTOR, true);
    folder.extend(entry(&[1], ROOT, SECTOR, true));
    let mut contents = Vec::new();
    for (name, content) in files {
        folder.extend(entry(
            format!("{name};1").as_bytes(),
            at,
            content.len(),
            false,
        ));
        let content = fill(content.to_vec());
        at += content.len() / SECTOR;
        contents.extend(content);
    }

    let mut volume = vec![1];
    volume.extend(b"CD001\x01\0");
    volume.extend(padded("LINUX", 32));
    volume.extend(padded("cidata", 32));
    volume.extend([0; 8]);
    volume.extend(both32(at));
    volume.extend([0; 32]);
    volume.extend(both16(1));
    volume.extend(both16(1));
    volume.extend(both16(2048));
    // The table of the folders: 10 bytes, at 18 and at 19.
    volume.extend(both32(10));
    volume.extend(18u32.to_le_bytes());
    volume.extend([0; 4]);
    volume.extend(19u32.to_be_bytes());
    volume.extend([0; 4]);
    volume.extend(entry(&[0], ROOT, SECTOR, true));
    volume.extend(padded("", 128 * 4 + 37 * 3));
    let date = b"2026010100000000\0";
    let never = b"0000000000000000\0";
    for when in [date, date, never, never] {
        volume.extend(when);
    }
    volume.extend([1, 0]);

    let root = u32::try_from(ROOT).unwrap_or_default();
    let table = |sector: [u8; 4], one: [u8; 2]| {
        let mut table = vec![1, 0];
        table.extend(sector);
        table.extend(one);
        table.extend([0, 0]);
        table
    };
    let mut disk = vec![0; 16 * SECTOR];
    disk.extend(fill(volume));
    disk.extend(fill(b"\xffCD001\x01".to_vec()));
    disk.extend(fill(table(root.to_le_bytes(), 1u16.to_le_bytes())));
    disk.extend(fill(table(root.to_be_bytes(), 1u16.to_be_bytes())));
    disk.extend(fill(folder));
    disk.extend(contents);
    disk
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use hostrix_contracts::cloud::{Capacity, Image};

    use super::*;

    #[test]
    fn a_provider_is_given_the_user_then_the_script() {
        let mut image = crate::catalog::Catalog::default()
            .find("debian-13", "x86_64")
            .cloned()
            .unwrap();
        image.user = "visitor".into();
        let plan = |setup: &str, image: Image| MachinePlan {
            id: InstanceId::new(),
            name: "web".into(),
            image,
            capacity: Capacity::default(),
            keys: vec!["ssh-ed25519 AAAA me".into()],
            setup: setup.into(),
        };
        let theirs = "#cloud-config\nusers:\n  - name: second\nruncmd:\n  - echo été > /made\n";
        let text = user_data(&plan(theirs, image.clone()));
        let parts = |text: &str| -> Vec<(String, String)> {
            let end = format!("--{}", text.split('"').nth(1).unwrap());
            let parts = text.split(&end).skip(1);
            let read = |part: &str| {
                let (head, body) = part.split_once("\n\n")?;
                let kind = head.split("text/").nth(1)?.split(';').next()?;
                let body = base64::engine::general_purpose::STANDARD.decode(body.replace('\n', ""));
                Some((kind.to_owned(), String::from_utf8(body.unwrap()).unwrap()))
            };
            parts.filter_map(read).collect()
        };
        let both = parts(&text);
        assert_eq!(both.len(), 2);
        assert_eq!(both[1], ("cloud-config".to_owned(), theirs.to_owned()));
        let ours = both[0].1.strip_prefix("#cloud-config\n").unwrap();
        let ours: serde_json::Value = serde_json::from_str(ours).unwrap();
        assert_eq!(ours["users"][0]["name"], "visitor");
        assert_eq!(ours["hostname"], "web");
        let script = parts(&user_data(&plan("#!/bin/sh\n", image.clone())));
        assert_eq!(script[1].0, "x-shellscript");
        assert_eq!(parts(&user_data(&plan("", image))).len(), 1);
    }
}
