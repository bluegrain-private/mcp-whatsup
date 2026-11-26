use chrono::{Duration, Utc};
use whatsapp_rust::{buffa::Message as ProtoMessage, prelude::*};
use whatsup::{crypto::Vault, model::*, provider::project};
fn personal() -> SourceRef {
    SourceRef {
        kind: SourceKind::Personal,
        id: "+18095550123".into(),
    }
}
#[test]
fn sources_are_canonical() {
    assert!(personal().validate().is_ok());
    for id in ["+0123456789", "1234567890", "+1234", "+1234567/../"] {
        assert!(
            SourceRef {
                kind: SourceKind::Personal,
                id: id.into()
            }
            .validate()
            .is_err()
        );
    }
    for (kind, id) in [
        (SourceKind::Group, "1203-45@g.us"),
        (SourceKind::Channel, "120345@newsletter"),
    ] {
        assert!(
            SourceRef {
                kind,
                id: id.into()
            }
            .validate()
            .is_ok()
        );
    }
    for id in ["1203@newsletter", "1203:2@g.us", "12--34@g.us", "-123@g.us"] {
        assert!(
            SourceRef {
                kind: SourceKind::Group,
                id: id.into()
            }
            .validate()
            .is_err()
        );
    }
}
#[test]
fn attachments_enforce_source_limits() {
    let mut a = Attachment {
        kind: "image".into(),
        mime: "image/png".into(),
        filename: "".into(),
        caption: "hi".into(),
    };
    assert!(a.validate(MAX_MEDIA).is_ok());
    assert!(a.validate(MAX_MEDIA + 1).is_err());
    assert!(a.validate(0).is_err());
    a.mime = "image/*".into();
    assert!(a.validate(1).is_err());
    a.kind = "audio".into();
    a.mime = "audio/ogg".into();
    assert!(a.validate(1).is_err());
    a.caption.clear();
    assert!(a.validate(1).is_ok());
    a.kind = "document".into();
    assert!(a.validate(1).is_err());
    a.filename = "invoice.pdf".into();
    assert!(a.validate(1).is_ok());
    a.filename = "../private".into();
    assert!(a.validate(1).is_err());
}
#[test]
fn vault_detects_tampering_and_wrong_key() {
    let v = Vault::new(&[1; 32]);
    let sealed = v.seal(b"private descriptor").unwrap();
    assert!(!sealed.windows(18).any(|w| w == b"private descriptor"));
    assert_eq!(v.open(&sealed).unwrap(), b"private descriptor");
    assert!(Vault::new(&[2; 32]).open(&sealed).is_err());
    let mut modified = sealed;
    modified[25] ^= 1;
    assert!(v.open(&modified).is_err());
    assert!(v.open(b"truncated").is_err());
}
#[test]
fn text_projection_preserves_source_sender_and_anchor() {
    let mut message = wa::Message::default();
    message.conversation = Some("hello".into());
    let timestamp = Utc::now();
    let m = project(
        &message,
        personal(),
        "abc".into(),
        "different-sender@lid".into(),
        false,
        timestamp,
        None,
        true,
    )
    .unwrap()
    .unwrap();
    assert_eq!(m.source, personal());
    assert_eq!(m.sender, "different-sender@lid");
    assert_eq!(m.body, "hello");
    assert_eq!(m.expires_at, timestamp + Duration::days(90));
    assert_eq!(m.anchor["id"], "abc");
    assert_eq!(m.anchor["timestamp_ms"], timestamp.timestamp_millis());
}
#[test]
fn ephemeral_and_view_once_never_become_permanent() {
    let mut inner = wa::Message::default();
    inner.conversation = Some("temporary".into());
    let timestamp = Utc::now();
    let m = project(
        &inner,
        personal(),
        "id".into(),
        "sender".into(),
        false,
        timestamp,
        Some(60),
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(m.expires_at, timestamp + Duration::seconds(60));
    let mut once = wa::Message::default();
    let mut wrapper = wa::message::FutureProofMessage::default();
    wrapper.message = MessageField::some(inner);
    once.view_once_message_v2 = MessageField::some(wrapper);
    assert!(
        project(
            &once,
            personal(),
            "id".into(),
            "sender".into(),
            false,
            timestamp,
            None,
            false
        )
        .unwrap()
        .is_none()
    );
    let mut ephemeral = wa::Message::default();
    let mut wrapper = wa::message::FutureProofMessage::default();
    wrapper.message = MessageField::some(once);
    ephemeral.ephemeral_message = MessageField::some(wrapper);
    assert!(
        project(
            &ephemeral,
            personal(),
            "id".into(),
            "sender".into(),
            false,
            timestamp,
            None,
            false
        )
        .unwrap()
        .is_none()
    );
}
#[test]
fn media_descriptor_round_trips_without_process_state() {
    let mut message = wa::Message::default();
    let mut image = wa::message::ImageMessage::default();
    image.caption = Some("caption".into());
    image.mimetype = Some("image/png".into());
    image.file_length = Some(123);
    image.media_key = Some(vec![9; 32]);
    message.image_message = MessageField::some(image);
    let m = project(
        &message,
        personal(),
        "id".into(),
        "sender".into(),
        false,
        Utc::now(),
        None,
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(m.body, "caption");
    let (a, descriptor, size) = m.media.unwrap();
    assert_eq!(a.kind, "image");
    assert_eq!(size, 123);
    let decoded = wa::Message::decode(&mut descriptor.as_slice()).unwrap();
    assert_eq!(decoded.image_message.file_length, Some(123));
}
#[test]
fn deletion_is_a_tombstone_not_regular_text() {
    let mut message = wa::Message::default();
    let mut protocol = wa::message::ProtocolMessage::default();
    protocol.r#type = Some(wa::message::protocol_message::Type::REVOKE);
    let mut key = wa::MessageKey::default();
    key.id = Some("original".into());
    protocol.key = MessageField::some(key);
    message.protocol_message = MessageField::some(protocol);
    let m = project(
        &message,
        personal(),
        "revoke".into(),
        "sender".into(),
        false,
        Utc::now(),
        None,
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(m.delete_id.as_deref(), Some("original"));
}
#[test]
fn tool_catalog_requires_explicit_write_parameters() {
    let tools = whatsup::mcp::tools();
    assert_eq!(tools.len(), 14);
    for name in ["wa_send_text", "wa_send_media"] {
        let t = tools.iter().find(|t| t.name == name).unwrap();
        let schema = serde_json::to_value(&t.input_schema).unwrap();
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("idempotency_key"))
        );
        assert_eq!(t.annotations.as_ref().unwrap().read_only_hint, Some(false));
    }
    assert!(serde_json::from_value::<ToolArgs>(serde_json::json!({"path":"/etc/passwd"})).is_err());
}

#[test]
fn attachment_context_expiry_applies_to_audio_video_and_documents() {
    let timestamp = Utc::now();
    for kind in ["audio", "video", "document"] {
        let mut message = wa::Message::default();
        let mut context = wa::ContextInfo::default();
        context.expiration = Some(60);
        match kind {
            "audio" => {
                let mut a = wa::message::AudioMessage::default();
                a.context_info = MessageField::some(context);
                message.audio_message = MessageField::some(a);
            }
            "video" => {
                let mut a = wa::message::VideoMessage::default();
                a.context_info = MessageField::some(context);
                message.video_message = MessageField::some(a);
            }
            _ => {
                let mut a = wa::message::DocumentMessage::default();
                a.context_info = MessageField::some(context);
                message.document_message = MessageField::some(a);
            }
        }
        let projected = project(
            &message,
            personal(),
            "id".into(),
            "sender".into(),
            false,
            timestamp,
            None,
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            projected.expires_at,
            timestamp + Duration::seconds(60),
            "{kind}"
        );
    }
}
