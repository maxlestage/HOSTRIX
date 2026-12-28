use super::*;
use aws_lc_rs::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};

/// A device that reads what it is sent, as a browser does.
struct Reader {
    private: agreement::PrivateKey,
    auth: [u8; 16],
}

impl Reader {
    fn new() -> Self {
        Reader {
            private: agreement::PrivateKey::generate(&ECDH_P256).unwrap(),
            auth: [7; 16],
        }
    }

    fn device(&self, endpoint: &str) -> Device {
        Device {
            endpoint: endpoint.to_owned(),
            public_key: URL_SAFE_NO_PAD.encode(self.private.compute_public_key().unwrap()),
            auth: URL_SAFE_NO_PAD.encode(self.auth),
        }
    }

    /// What `body` says, padding included; `None` when it is not for it.
    fn opens(&self, body: &[u8]) -> Option<Vec<u8>> {
        let (salt, sender) = (&body[..16], &body[21..86]);
        let own = self.private.compute_public_key().unwrap();
        let first = agreement::agree(
            &self.private,
            agreement::UnparsedPublicKey::new(&ECDH_P256, sender),
            (),
            |shared| Ok(mac(&self.auth, &[shared])),
        )
        .ok()?;
        let ikm = mac(&first, &[b"WebPush: info\0", own.as_ref(), sender, &[1]]);
        let second = mac(salt, &[&ikm]);
        let key = mac(&second, &[b"Content-Encoding: aes128gcm\0", &[1]]);
        let nonce = mac(&second, &[b"Content-Encoding: nonce\0", &[1]]);
        let mut sealed = body[86..].to_vec();
        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key[..16]).unwrap());
        let nonce = Nonce::try_assume_unique_for_key(&nonce[..12]).unwrap();
        let plain = key.open_in_place(nonce, Aad::empty(), &mut sealed).ok()?;
        Some(plain.to_vec())
    }

    fn reads(&self, body: &[u8]) -> Option<Message> {
        let plain = self.opens(body)?;
        let end = plain.iter().rposition(|byte| *byte != 0)?;
        assert_eq!(plain[end], 2, "the mark of the last record");
        serde_json::from_slice(&plain[..end]).ok()
    }
}

fn message() -> Message {
    Message {
        title: "shop".into(),
        body: "The deployment failed".into(),
        tag: "deploy shop".into(),
        open: "app/shop".into(),
        severity: Severity::Warning,
    }
}

const PHONE: &str = "https://web.push.apple.com/QGuQyavXutnMH";

/// The example of RFC 8291, appendix A.
#[test]
fn it_encrypts_as_the_standard_says() {
    let from = |text| URL_SAFE_NO_PAD.decode(text).unwrap();
    let own = from("yfWPiYE-n46HLnH0KqZOF1fJJU3MYrct3AELtAQ-oRw");
    let own = agreement::PrivateKey::from_private_key(&ECDH_P256, &own).unwrap();
    let mut plain = b"When I grow up, I want to be a watermelon".to_vec();
    plain.push(2);
    let body = encrypt_with(
        &plain,
        &from("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
        &from("BTBZMqHH6r4Tts7J_aSIgg"),
        &own,
        from("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap(),
    )
    .unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.encode(body),
        "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27ml\
         mlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPT\
         pK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
    );
}

#[test]
fn only_the_device_reads_it_and_its_length_says_nothing() {
    let (phone, other) = (Reader::new(), Reader::new());
    let device = phone.device(PHONE);
    let short = encrypt(&serde_json::to_vec(&message()).unwrap(), &device).unwrap();
    assert_eq!(phone.reads(&short), Some(message()));
    assert_eq!(other.reads(&short), None);
    let longer = Message {
        body: "The deployment of the new version failed".into(),
        ..message()
    };
    let longer = encrypt(&serde_json::to_vec(&longer).unwrap(), &device).unwrap();
    assert_eq!(short.len(), longer.len());
    // Never twice the same.
    let again = encrypt(&serde_json::to_vec(&message()).unwrap(), &device).unwrap();
    assert_ne!(short, again);
    // As every service takes, at the longest.
    let longest = encrypt(&[b'x'; LARGEST], &device).unwrap();
    assert!(longest.len() <= 4096, "{}", longest.len());
    assert!(encrypt(&[b'x'; LARGEST + 1], &device).is_err());
}

#[test]
fn keys_that_are_none_are_refused() {
    let good = Reader::new().device(PHONE);
    assert!(check_keys(&good).is_ok());
    let mut off_the_curve = vec![1; 65];
    off_the_curve[0] = 4;
    for public_key in ["", "%%%", "AAAA", &URL_SAFE_NO_PAD.encode(off_the_curve)] {
        let device = Device {
            public_key: public_key.to_owned(),
            ..good.clone()
        };
        assert!(check_keys(&device).is_err(), "{public_key}");
    }
    let device = Device {
        auth: "c2hvcnQ".into(),
        ..good.clone()
    };
    assert!(check_keys(&device).is_err());
    assert!(!format!("{good:?}").contains("apple"));
}

#[test]
fn only_push_services_are_written_to() {
    let services: Vec<String> = SERVICES.iter().map(|&s| s.to_owned()).collect();
    for good in [
        PHONE,
        "https://api.push.apple.com/x",
        "https://fcm.googleapis.com/fcm/send/abc:def",
        "https://updates.push.services.mozilla.com/wpush/v2/gAAAA",
        "https://db5p.notify.windows.com/w/?token=x",
    ] {
        assert!(check_endpoint(good, &services).is_ok(), "{good}");
    }
    for bad in [
        "http://web.push.apple.com/x",
        "https://web.push.apple.com:8443/x",
        "https://user@web.push.apple.com/x",
        "https://169.254.169.254/latest/meta-data",
        "https://127.0.0.1/x",
        "https://localhost/x",
        "https://fcm.googleapis.com.example.com/x",
        "https://evilpush.apple.com/x",
        "https://notify.windows.com/x",
        "https://.push.apple.com.evil/x",
        "ftp://web.push.apple.com/x",
        "web.push.apple.com",
        "",
    ] {
        assert!(check_endpoint(bad, &services).is_err(), "{bad}");
    }
}

#[test]
fn the_key_is_always_the_same_and_signs() {
    let key = Key::from_seed(&Secret::new([3; 32])).unwrap();
    assert_eq!(
        key.public(),
        Key::from_seed(&Secret::new([3; 32])).unwrap().public()
    );
    let other = Key::from_seed(&Secret::new([4; 32])).unwrap();
    assert_ne!(key.public(), other.public());

    let service = "https://web.push.apple.com";
    let said = key
        .authorization(service, "https://cloud.example.com", 1000)
        .unwrap();
    let (token, public) = said
        .strip_prefix("vapid t=")
        .and_then(|rest| rest.split_once(", k="))
        .unwrap();
    assert_eq!(public, key.public());
    let (signed, signature) = token.rsplit_once('.').unwrap();
    let public = URL_SAFE_NO_PAD.decode(public).unwrap();
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, public)
        .verify(
            signed.as_bytes(),
            &URL_SAFE_NO_PAD.decode(signature).unwrap(),
        )
        .unwrap();
    let claims = URL_SAFE_NO_PAD
        .decode(signed.split_once('.').unwrap().1)
        .unwrap();
    let claims: serde_json::Value = serde_json::from_slice(&claims).unwrap();
    assert_eq!(claims["aud"], service);
    assert_eq!(claims["sub"], "https://cloud.example.com");
    // A day at most, or the services refuse it.
    assert_eq!(claims["exp"], 1000 + GOOD_FOR);

    // The same for an hour, and one for each service.
    let at = |service, now| key.authorization(service, "https://cloud.example.com", now);
    assert_eq!(at(service, 1000 + SIGNED_FOR - 1).unwrap(), said);
    assert_ne!(at("https://fcm.googleapis.com", 1000).unwrap(), said);
    assert_ne!(at(service, 1000 + SIGNED_FOR).unwrap(), said);
}

#[test]
fn a_message_says_what_the_services_need() {
    let key = Key::from_seed(&Secret::new([3; 32])).unwrap();
    let post = WebPush::new(key, "https://cloud.example.com", &[]).unwrap();
    let reader = Reader::new();
    let device = reader.device(PHONE);
    let url = check_endpoint(PHONE, &post.services).unwrap();
    let request = post.request(url, &device, &message(), 1000).unwrap();
    let request = request.build().unwrap();
    let header = |name: &str| request.headers()[name].to_str().unwrap().to_owned();
    assert_eq!(header("content-encoding"), "aes128gcm");
    assert_eq!(header("urgency"), "normal");
    assert_eq!(header("ttl"), "86400");
    assert_eq!(header("topic").len(), 32);
    assert!(!format!("{:?}", request.headers()).contains("shop"));
    let body = request.body().unwrap().as_bytes().unwrap();
    assert_eq!(reader.reads(body), Some(message()));

    assert_eq!(outcome(201).unwrap(), Sent::Taken);
    assert_eq!(outcome(410).unwrap(), Sent::Gone);
    assert_eq!(outcome(404).unwrap(), Sent::Gone);
    assert!(outcome(302).is_err());
    assert!(outcome(429).is_err());
    assert!(post.check("https://10.0.0.1/x").is_err());
}
