//! Images in a message, the engine side: adding (type by content, header bounds, size, label,
//! budgets, who may), reading, removing, which message carries one, and the sweeps.
#[path = "support/reopen.rs"]
mod reopen;
#[path = "support/rights.rs"]
mod rights;

#[path = "support/images.rs"]
mod images;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine as _;
use relay_agents::api::{ApiCode, ApiError};
use relay_agents::engine::{Engine, MAX_UNSENT_PER_THREAD, NewThread, UNSENT_MAX_AGE};
use relay_agents::model::{AccessMode, Agent, Caller, MessageState, Project, Thread};
use relay_agents::provider::Provider;
use relay_agents::providers::fake::FakeProvider;
use relay_agents::store::{AttachmentBudgets, Budget, NewAttachment, Store, StoreError};
use relay_core::process_lock::LockBy;
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const MIB: usize = 1024 * 1024;
const WAIT: Duration = Duration::from_secs(5);

fn providers() -> HashMap<Agent, Arc<dyn Provider>> {
    let step = Duration::from_millis(2);
    let mut map: HashMap<Agent, Arc<dyn Provider>> = HashMap::new();
    map.insert(
        Agent::Claude,
        Arc::new(FakeProvider::for_agent(Agent::Claude, step).with_images(5 * MIB as u64)),
    );
    map.insert(
        Agent::Codex,
        Arc::new(FakeProvider::for_agent(Agent::Codex, step).with_images(10 * MIB as u64)),
    );
    map.insert(
        Agent::Antigravity,
        Arc::new(FakeProvider::for_agent(Agent::Antigravity, step)),
    );
    map
}

struct Setup {
    _tmp: TempDir,
    data: PathBuf,
    engine: Arc<Engine>,
    project: Project,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.engine.shutdown();
    }
}

fn setup_with(clock: Option<fn() -> i64>) -> Setup {
    let tmp = tempdir().unwrap();
    let data = tmp.path().join("data");
    let store = match clock {
        Some(clock) => Store::open_with(&data, LockBy::Cli, clock).unwrap(),
        None => Store::open(&data, LockBy::Cli).unwrap(),
    };
    let engine = rights::allowing(Engine::new(store, providers()).unwrap());
    let folder = tmp.path().join("repo");
    fs::create_dir_all(&folder).unwrap();
    let project = engine.add_project(&folder).unwrap();
    Setup {
        _tmp: tmp,
        data,
        engine,
        project,
    }
}

fn setup() -> Setup {
    setup_with(None)
}

fn thread(engine: &Engine, project_id: &str, agent: Agent) -> Thread {
    engine
        .create_thread(NewThread {
            project_id: project_id.to_owned(),
            agent,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "Images".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap()
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn add(
    engine: &Engine,
    caller: &Caller,
    thread_id: &str,
    name: &str,
    bytes: &[u8],
) -> Result<Value, ApiError> {
    engine
        .call(
            caller,
            "attachment.add",
            json!({ "threadId": thread_id, "name": name, "data": b64(bytes) }),
        )
        .map(|answer| answer["attachment"].clone())
}

fn add_ok(engine: &Engine, thread_id: &str, name: &str, bytes: &[u8]) -> String {
    add(engine, &Caller::Desktop, thread_id, name, bytes)
        .unwrap_or_else(|err| panic!("add {name}: {err:?}"))["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn refused(result: Result<Value, ApiError>, code: ApiCode, text: &str) {
    let err = result.expect_err("expected a refusal");
    assert_eq!(err.code, code, "{err:?}");
    assert_eq!(err.message, text);
}

fn send(
    engine: &Engine,
    caller: &Caller,
    thread_id: &str,
    msg_id: &str,
    text: &str,
    attachments: &[&str],
) -> Result<Value, ApiError> {
    engine.call(
        caller,
        "thread.send",
        json!({
            "id": thread_id,
            "clientMsgId": msg_id,
            "text": text,
            "attachments": attachments,
        }),
    )
}

fn wait_message(engine: &Engine, id: &str, state: MessageState) {
    let deadline = Instant::now() + WAIT;
    loop {
        let found = engine.with_store(|s| s.message(id)).unwrap();
        if found.as_ref().is_some_and(|m| m.state == state) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "message {id} never reached {state:?}: {found:?}"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn files_under(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(files_under(&path));
        } else {
            out.push(path);
        }
    }
    out
}

fn unsent(engine: &Engine, id: &str) -> bool {
    engine.with_store(|s| s.attachment_unsent(id)).unwrap()
}

#[test]
fn each_type_is_taken_by_its_bytes_named_by_its_id_and_read_back_whole() {
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let cases: [(&str, Vec<u8>, &str); 5] = [
        ("a.png", images::png(640, 480), "image/png"),
        ("b.jpg", images::jpeg(800, 600), "image/jpeg"),
        ("c.gif", images::gif(16, 16, 1), "image/gif"),
        ("d.webp", images::webp(1920, 1080, false), "image/webp"),
        // A declared name says nothing about the type.
        ("e.gif", images::webp_lossless(300, 200), "image/webp"),
    ];
    for (name, bytes, mime) in cases {
        let att = add(&s.engine, &Caller::Desktop, &t.id, name, &bytes).unwrap();
        assert_eq!(att["mime"], mime, "{name}");
        assert_eq!(att["name"], name);
        assert_eq!(att["bytes"], bytes.len());
        assert_eq!(att["threadId"], t.id.as_str());
        let id = att["id"].as_str().unwrap();
        // The file is named by the id alone, never by the name.
        let path = s.data.join("attachments").join(&t.id).join(id);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let got = s
            .engine
            .call(&Caller::Desktop, "attachment.get", json!({ "id": id }))
            .unwrap();
        assert_eq!(got["attachment"], att);
        assert_eq!(got["data"], b64(&bytes));
        assert!(unsent(&s.engine, id));
    }
}

#[test]
fn an_image_whose_file_was_replaced_on_disk_is_refused_when_read() {
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let bytes = images::png(64, 64);
    let id = add_ok(&s.engine, &t.id, "a.png", &bytes);
    let path = s.data.join("attachments").join(&t.id).join(&id);
    let get = || {
        s.engine
            .call(&Caller::Desktop, "attachment.get", json!({ "id": id }))
    };
    assert!(get().is_ok());

    let text = "This image's file was changed after it was added, so it is not read.";
    // Larger than any image: refused once the limit is read, not loaded whole.
    fs::write(&path, vec![0u8; 11 * MIB]).unwrap();
    refused(get(), ApiCode::Invalid, text);
    // Another size than was added.
    fs::write(&path, &bytes[..bytes.len() - 1]).unwrap();
    refused(get(), ApiCode::Invalid, text);
    // The file it was added with reads again.
    fs::write(&path, &bytes).unwrap();
    assert!(get().is_ok());

    // Read at most the limit of the agent it goes to.
    let big = s.data.join("big.png");
    fs::write(&big, vec![0u8; 6 * MIB]).unwrap();
    let err = relay_agents::images::read_stored(&big, 5 * MIB as u64).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(err.to_string(), "it is larger than 5 MB");
    assert_eq!(
        relay_agents::images::read_stored(&big, 10 * MIB as u64)
            .unwrap()
            .len(),
        6 * MIB
    );
}

#[test]
fn an_image_is_taken_only_when_its_whole_structure_reads() {
    use relay_agents::images::{ImageRefusal, ImageType, check};

    let unreadable = Err(ImageRefusal::Header);
    let animated = Err(ImageRefusal::Animated);
    let kind = |bytes: &[u8]| check(bytes).map(|info| (info.kind, info.width, info.height));

    // GIF: every block to the trailer, exactly one picture.
    let gif = images::gif(30, 20, 1);
    assert_eq!(kind(&gif), Ok((ImageType::Gif, 30, 20)));
    let mut broken = gif[..gif.len() - 1].to_vec();
    broken.extend_from_slice(&[0x99, 0x2c, 0x3b]);
    assert_eq!(
        check(&broken),
        unreadable,
        "a chain that breaks after the picture"
    );
    let cut = gif[..gif.len() - 3].to_vec();
    assert_eq!(
        check(&cut),
        unreadable,
        "cut off in the middle of its picture"
    );
    let no_trailer = gif[..gif.len() - 1].to_vec();
    assert_eq!(check(&no_trailer), unreadable, "ends before the trailer");
    let no_picture = images::gif(30, 20, 0);
    assert_eq!(check(&no_picture), unreadable, "no picture");
    let mut after = gif.clone();
    after.extend_from_slice(&images::gif(30, 20, 1)[13..]);
    assert_eq!(check(&after), unreadable, "bytes after the trailer");
    assert_eq!(check(&images::gif(30, 20, 2)), animated);
    let mut two_then_broken = images::gif(30, 20, 2);
    let last = two_then_broken.len() - 1;
    two_then_broken[last] = 0x99;
    assert_eq!(check(&two_then_broken), unreadable);
    let mut bad_code_size = gif.clone();
    // The LZW code size of the one picture: after the header (13), the extension (8) and the
    // descriptor (10).
    bad_code_size[13 + 8 + 10] = 12;
    assert_eq!(check(&bad_code_size), unreadable);
    // The picture's descriptor (after the header and the extension): its offset, then its own
    // width and height. A picture larger than the screen, or reaching outside it, is refused.
    let descriptor = 13 + 8;
    let with = |at: usize, value: u16| {
        let mut changed = gif.clone();
        changed[descriptor + at..descriptor + at + 2].copy_from_slice(&value.to_le_bytes());
        changed
    };
    assert_eq!(check(&with(5, 31)), unreadable, "wider than the screen");
    assert_eq!(check(&with(7, 21)), unreadable, "taller than the screen");
    assert_eq!(check(&with(5, 0)), unreadable, "no width of its own");
    assert_eq!(check(&with(1, 1)), unreadable, "moved past the right edge");
    assert_eq!(check(&with(3, 1)), unreadable, "moved past the bottom edge");
    let smaller = {
        let mut changed = with(5, 10);
        changed[descriptor + 7..descriptor + 9].copy_from_slice(&5u16.to_le_bytes());
        changed[descriptor + 1..descriptor + 3].copy_from_slice(&20u16.to_le_bytes());
        changed[descriptor + 3..descriptor + 5].copy_from_slice(&15u16.to_le_bytes());
        changed
    };
    assert_eq!(
        kind(&smaller),
        Ok((ImageType::Gif, 30, 20)),
        "a smaller picture inside the screen"
    );

    // PNG: IHDR first, an IDAT, IEND last with nothing after it; acTL makes it animated.
    let png = images::png(40, 10);
    assert_eq!(kind(&png), Ok((ImageType::Png, 40, 10)));
    assert_eq!(check(&png[..png.len() - 12]), unreadable, "no IEND");
    let mut after = png.clone();
    after.push(0);
    assert_eq!(check(&after), unreadable, "bytes after IEND");
    let mut long_chunk = png.clone();
    long_chunk[8 + 25..8 + 25 + 4].copy_from_slice(&1000u32.to_be_bytes());
    assert_eq!(
        check(&long_chunk),
        unreadable,
        "a chunk longer than the file"
    );
    assert_eq!(check(&images::apng(40, 10)), animated);

    // JPEG: one frame header, a scan, the end of image; bytes after it are not read.
    let jpeg = images::jpeg(64, 48);
    assert_eq!(kind(&jpeg), Ok((ImageType::Jpeg, 64, 48)));
    assert_eq!(
        check(&jpeg[..jpeg.len() - 2]),
        unreadable,
        "no end of image"
    );
    let mut motion_photo = jpeg.clone();
    motion_photo.extend_from_slice(b"\0\0\0\x18ftypmp42 trailing video");
    assert_eq!(kind(&motion_photo), Ok((ImageType::Jpeg, 64, 48)));
    let sof_at = jpeg.windows(2).position(|w| w == [0xff, 0xc0]).unwrap();
    let mut two_frames = jpeg.clone();
    two_frames.splice(sof_at..sof_at, jpeg[sof_at..sof_at + 19].to_vec());
    assert_eq!(check(&two_frames), unreadable, "two frame headers");
    let sos_at = jpeg.windows(2).position(|w| w == [0xff, 0xda]).unwrap();
    let mut no_scan = jpeg[..sos_at].to_vec();
    no_scan.extend_from_slice(&[0xff, 0xd9]);
    assert_eq!(check(&no_scan), unreadable, "no scan");

    // WebP: the RIFF size covers the file; exactly one picture, the canvas's size.
    assert_eq!(
        kind(&images::webp(50, 60, false)),
        Ok((ImageType::Webp, 50, 60))
    );
    assert_eq!(
        kind(&images::webp_lossless(7, 9)),
        Ok((ImageType::Webp, 7, 9))
    );
    assert_eq!(
        kind(&images::webp_lossy(33, 44)),
        Ok((ImageType::Webp, 33, 44))
    );
    assert_eq!(check(&images::webp(50, 60, true)), animated);
    let mut after = images::webp_lossless(7, 9);
    after.extend_from_slice(b"VP8L");
    assert_eq!(check(&after), unreadable, "bytes past the RIFF size");
    let mut mismatch = images::webp(50, 60, false);
    let canvas_at = 12 + 8 + 4;
    mismatch[canvas_at] = 99;
    assert_eq!(
        check(&mismatch),
        unreadable,
        "a picture that is not the canvas's size"
    );
    let lone_vp8x = images::webp(50, 60, false)[..12 + 8 + 10].to_vec();
    let mut lone_vp8x = lone_vp8x;
    let riff = (lone_vp8x.len() - 8) as u32;
    lone_vp8x[4..8].copy_from_slice(&riff.to_le_bytes());
    assert_eq!(check(&lone_vp8x), unreadable, "no picture");

    // The engine gives the same sentence for each.
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    refused(
        add(&s.engine, &Caller::Desktop, &t.id, "broken.gif", &broken),
        ApiCode::Invalid,
        "The image could not be read.",
    );
}

#[test]
fn a_name_is_only_a_label() {
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let png = images::png(10, 10);
    let att = add(
        &s.engine,
        &Caller::Desktop,
        &t.id,
        "../../etc/pa\nss\u{202e}wd.png",
        &png,
    )
    .unwrap();
    assert_eq!(att["name"], "passwd.png");
    let att = add(&s.engine, &Caller::Desktop, &t.id, "/tmp/\u{200f}\t", &png).unwrap();
    assert_eq!(att["name"], "image.png");
    let long = format!("{}.png", "x".repeat(300));
    let att = add(&s.engine, &Caller::Desktop, &t.id, &long, &png).unwrap();
    assert_eq!(att["name"].as_str().unwrap().chars().count(), 120);
    // Nothing named by the label was written anywhere.
    for path in files_under(&s.data.join("attachments")) {
        let file = path.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!(file.len(), 32, "{file}");
        assert!(file.chars().all(|c| c.is_ascii_hexdigit()), "{file}");
    }
}

#[test]
fn what_is_not_an_image_or_too_large_is_refused_and_nothing_is_kept() {
    let s = setup();
    let codex = thread(&s.engine, &s.project.id, Agent::Codex);
    let claude = thread(&s.engine, &s.project.id, Agent::Claude);
    let agy = thread(&s.engine, &s.project.id, Agent::Antigravity);
    let d = Caller::Desktop;
    let type_text = "Only PNG, JPEG, GIF and WebP images can be added.";

    refused(
        add(&s.engine, &d, &codex.id, "doc.pdf", images::PDF),
        ApiCode::Invalid,
        type_text,
    );
    refused(
        add(&s.engine, &d, &codex.id, "logo.svg", images::SVG),
        ApiCode::Invalid,
        type_text,
    );
    refused(
        add(&s.engine, &d, &codex.id, "photo.png", images::TEXT),
        ApiCode::Invalid,
        type_text,
    );

    let big = images::png_len(100, 100, 10 * MIB + 1);
    refused(
        add(&s.engine, &d, &codex.id, "big.png", &big),
        ApiCode::Invalid,
        "An image can be at most 10 MB.",
    );
    // Within the engine's limit, over what Claude Code takes: refused here, not in the turn.
    let six = images::png_len(100, 100, 6 * MIB);
    refused(
        add(&s.engine, &d, &claude.id, "six.png", &six),
        ApiCode::Invalid,
        "Claude Code takes images of at most 5 MB.",
    );
    add(&s.engine, &d, &codex.id, "six.png", &six).unwrap();
    refused(
        add(&s.engine, &d, &agy.id, "a.png", &images::png(1, 1)),
        ApiCode::Invalid,
        "Antigravity does not take images.",
    );

    refused(
        add(
            &s.engine,
            &d,
            &codex.id,
            "wide.png",
            &images::png(9_000, 10),
        ),
        ApiCode::Invalid,
        "An image can be at most 8,192 pixels on a side.",
    );
    refused(
        add(
            &s.engine,
            &d,
            &codex.id,
            "huge.jpg",
            &images::jpeg(7_000, 7_000),
        ),
        ApiCode::Invalid,
        "An image can have at most 40,000,000 pixels in all.",
    );
    refused(
        add(
            &s.engine,
            &d,
            &codex.id,
            "anim.gif",
            &images::gif(10, 10, 2),
        ),
        ApiCode::Invalid,
        "Animated images cannot be added.",
    );
    refused(
        add(
            &s.engine,
            &d,
            &codex.id,
            "anim.webp",
            &images::webp(10, 10, true),
        ),
        ApiCode::Invalid,
        "Animated images cannot be added.",
    );
    let truncated = images::png(10, 10)[..18].to_vec();
    refused(
        add(&s.engine, &d, &codex.id, "cut.png", &truncated),
        ApiCode::Invalid,
        "The image could not be read.",
    );
    refused(
        add(
            &s.engine,
            &d,
            &codex.id,
            "cut.jpg",
            &[0xff, 0xd8, 0xff, 0xe0, 0x00],
        ),
        ApiCode::Invalid,
        "The image could not be read.",
    );
    refused(
        s.engine.call(
            &d,
            "attachment.add",
            json!({ "threadId": codex.id, "name": "x.png", "data": "not base64!" }),
        ),
        ApiCode::Invalid,
        "The image data is not valid base64.",
    );
    refused(
        add(&s.engine, &d, "no-such-thread", "a.png", &images::png(1, 1)),
        ApiCode::NotFound,
        "Not found.",
    );

    // Only the one accepted image is on disk.
    assert_eq!(files_under(&s.data.join("attachments")).len(), 1);
}

#[test]
fn a_device_adds_reads_and_removes_only_in_threads_it_may_see() {
    let s = setup();
    let hidden = thread(&s.engine, &s.project.id, Agent::Codex);
    let open_dir = s.data.parent().unwrap().join("phone-repo");
    fs::create_dir_all(&open_dir).unwrap();
    let open_project = s.engine.add_project(&open_dir).unwrap();
    s.engine.set_project_phone(&open_project.id, true).unwrap();
    let open = thread(&s.engine, &open_project.id, Agent::Codex);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let png = images::png(20, 20);

    refused(
        add(&s.engine, &phone, &hidden.id, "a.png", &png),
        ApiCode::NotFound,
        "Not found.",
    );
    let mine = add(&s.engine, &phone, &open.id, "a.png", &png).unwrap();
    let mine = mine["id"].as_str().unwrap();
    let desktop_hidden = add_ok(&s.engine, &hidden.id, "b.png", &png);

    // `attachment.get`: the desktop reads every image, a device only those of its projects.
    for id in [mine, desktop_hidden.as_str()] {
        s.engine
            .call(&Caller::Desktop, "attachment.get", json!({ "id": id }))
            .unwrap();
    }
    let got = s
        .engine
        .call(&phone, "attachment.get", json!({ "id": mine }))
        .unwrap();
    assert_eq!(got["data"], b64(&png));
    refused(
        s.engine
            .call(&phone, "attachment.get", json!({ "id": desktop_hidden })),
        ApiCode::NotFound,
        "Not found.",
    );
    refused(
        s.engine
            .call(&phone, "attachment.remove", json!({ "id": desktop_hidden })),
        ApiCode::NotFound,
        "Not found.",
    );
    refused(
        s.engine
            .call(&phone, "attachment.get", json!({ "id": "missing" })),
        ApiCode::NotFound,
        "Not found.",
    );

    // A project closed to phones closes its images too.
    s.engine.set_project_phone(&open_project.id, false).unwrap();
    refused(
        s.engine
            .call(&phone, "attachment.get", json!({ "id": mine })),
        ApiCode::NotFound,
        "Not found.",
    );
    s.engine.set_project_phone(&open_project.id, true).unwrap();
    s.engine
        .call(&phone, "attachment.remove", json!({ "id": mine }))
        .unwrap();
    refused(
        s.engine
            .call(&phone, "attachment.get", json!({ "id": mine })),
        ApiCode::NotFound,
        "Not found.",
    );
}

#[test]
fn budgets_of_a_thread_and_of_a_device_refuse_with_a_sentence_and_delete_nothing() {
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let png = images::png(4, 4);
    let mut ids = Vec::new();
    for i in 0..MAX_UNSENT_PER_THREAD {
        ids.push(add_ok(&s.engine, &t.id, &format!("{i}.png"), &png));
    }
    refused(
        add(&s.engine, &Caller::Desktop, &t.id, "41.png", &png),
        ApiCode::Invalid,
        "This thread already holds 40 images that are not sent. Send or remove some first.",
    );
    assert_eq!(files_under(&s.data.join("attachments")).len(), 40);
    // Sending some makes room: a sent image no longer counts.
    send(
        &s.engine,
        &Caller::Desktop,
        &t.id,
        "m1",
        "say hi",
        &[&ids[0], &ids[1]],
    )
    .unwrap();
    add_ok(&s.engine, &t.id, "41.png", &png);

    // A device: 50 MB of unsent images, then no more from it; the desktop may still add.
    let phone_dir = s.data.parent().unwrap().join("phone-repo");
    fs::create_dir_all(&phone_dir).unwrap();
    let p = s.engine.add_project(&phone_dir).unwrap();
    s.engine.set_project_phone(&p.id, true).unwrap();
    let pt = thread(&s.engine, &p.id, Agent::Codex);
    let phone = Caller::Device {
        id: "phone-1".to_owned(),
    };
    let ten = images::png_len(64, 64, 10 * MIB);
    for i in 0..5 {
        add(&s.engine, &phone, &pt.id, &format!("{i}.png"), &ten).unwrap();
    }
    refused(
        add(&s.engine, &phone, &pt.id, "6.png", &images::png(1, 1)),
        ApiCode::Invalid,
        "This device already added 50 MB of images that are not sent. Send or remove some first.",
    );
    let other = Caller::Device {
        id: "phone-2".to_owned(),
    };
    add(&s.engine, &other, &pt.id, "x.png", &png).unwrap();
    add_ok(&s.engine, &pt.id, "y.png", &png);
}

#[test]
fn store_budgets_count_unsent_attachments_only() {
    let tmp = tempdir().unwrap();
    let store = Store::open(tmp.path(), LockBy::Cli).unwrap();
    let project = store.add_project("/tmp/budget-proj").unwrap();
    let t = store
        .create_thread(NewThread {
            project_id: project.id.clone(),
            agent: Agent::Codex,
            account_id: None,
            account_name: None,
            native_id: None,
            title: "t".to_owned(),
            model: None,
            effort: None,
            access: AccessMode::Ask,
        })
        .unwrap();
    let budgets = AttachmentBudgets {
        per_thread: 3,
        total_bytes: 100,
        per_device_bytes: 40,
    };
    let insert = |id: &str, bytes: i64, device: Option<&str>| {
        store.insert_attachment(
            &NewAttachment {
                id,
                thread_id: &t.id,
                name: "n.png",
                mime: "image/png",
                bytes,
                device,
            },
            &budgets,
        )
    };
    insert("a1", 30, Some("d1")).unwrap();
    assert!(matches!(
        insert("a2", 11, Some("d1")),
        Err(StoreError::OverBudget(Budget::Device))
    ));
    insert("a2", 10, Some("d1")).unwrap();
    assert!(matches!(
        insert("a3", 61, None),
        Err(StoreError::OverBudget(Budget::Store))
    ));
    insert("a3", 60, None).unwrap();
    assert!(matches!(
        insert("a4", 0, None),
        Err(StoreError::OverBudget(Budget::Thread))
    ));
    // Nothing was deleted to make room.
    for id in ["a1", "a2", "a3"] {
        assert!(store.attachment(id).unwrap().is_some());
    }
}

#[test]
fn who_carries_an_image_decides_whether_it_may_be_removed() {
    let s = setup();
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let other = thread(&s.engine, &s.project.id, Agent::Codex);
    let d = Caller::Desktop;
    let png = images::png(8, 8);
    let six: Vec<String> = (0..6)
        .map(|i| add_ok(&s.engine, &t.id, &format!("{i}.png"), &png))
        .collect();
    let six: Vec<&str> = six.iter().map(String::as_str).collect();
    let theirs = add_ok(&s.engine, &other.id, "theirs.png", &png);

    refused(
        send(&s.engine, &d, &t.id, "m6", "say six", &six),
        ApiCode::Invalid,
        "A message can carry at most 5 images.",
    );
    refused(
        send(&s.engine, &d, &t.id, "m-other", "say x", &[six[0], &theirs]),
        ApiCode::Invalid,
        &format!("Attachment {theirs} does not belong to thread {}.", t.id),
    );
    refused(
        send(&s.engine, &d, &t.id, "m-missing", "say x", &["nope"]),
        ApiCode::Invalid,
        "Unknown attachment: nope.",
    );
    refused(
        send(&s.engine, &d, &t.id, "m-twice", "say x", &[six[0], six[0]]),
        ApiCode::Invalid,
        "A message cannot carry the same image twice.",
    );
    // Nothing was queued, and every image is still unsent.
    assert!(six.iter().all(|id| unsent(&s.engine, id)));

    // Removing before the send.
    s.engine
        .call(&d, "attachment.remove", json!({ "id": six[5] }))
        .unwrap();
    assert!(!s.data.join("attachments").join(&t.id).join(six[5]).exists());

    // A failed message carries its images; they cannot be removed.
    send(
        &s.engine,
        &d,
        &t.id,
        "m1",
        "fail provider",
        &[six[0], six[1]],
    )
    .unwrap();
    wait_message(&s.engine, "m1", MessageState::Failed);
    assert!(!unsent(&s.engine, six[0]));
    refused(
        s.engine
            .call(&d, "attachment.remove", json!({ "id": six[0] })),
        ApiCode::Invalid,
        "This image belongs to a sent message, so it cannot be removed.",
    );

    // "Try again": the same images in a new message of the same thread, while a turn runs, so
    // the retry waits in the queue.
    send(&s.engine, &d, &t.id, "m-run", "wait", &[]).unwrap();
    wait_message(&s.engine, "m-run", MessageState::Started);
    let retry = send(
        &s.engine,
        &d,
        &t.id,
        "m1-retry",
        "fail provider",
        &[six[0], six[1], six[2]],
    )
    .unwrap();
    assert_eq!(retry["queued"], true);
    assert!(!unsent(&s.engine, six[2]));

    // Taking the retry out of the queue frees only what nothing else carries.
    s.engine
        .call(
            &d,
            "queue.remove",
            json!({ "threadId": t.id, "messageId": "m1-retry" }),
        )
        .unwrap();
    assert!(unsent(&s.engine, six[2]));
    assert!(!unsent(&s.engine, six[0]));
    for id in [six[0], six[1]] {
        let got = s
            .engine
            .call(&d, "attachment.get", json!({ "id": id }))
            .unwrap();
        assert_eq!(got["data"], b64(&png));
    }
    s.engine
        .call(&d, "attachment.remove", json!({ "id": six[2] }))
        .unwrap();
    s.engine
        .call(&d, "thread.stop", json!({ "id": t.id }))
        .unwrap();
}

#[test]
fn a_crash_between_adding_and_sending_leaves_the_image_unsent() {
    let tmp = tempdir().unwrap();
    let data = tmp.path().join("data");
    let folder = tmp.path().join("repo");
    fs::create_dir_all(&folder).unwrap();
    let (thread_id, id) = {
        let engine = rights::allowing(
            Engine::new(Store::open(&data, LockBy::Cli).unwrap(), providers()).unwrap(),
        );
        let project = engine.add_project(&folder).unwrap();
        let t = thread(&engine, &project.id, Agent::Codex);
        let id = add_ok(&engine, &t.id, "a.png", &images::png(3, 3));
        // Dropped without a shutdown, as a crash leaves it.
        drop(engine);
        (t.id, id)
    };
    let engine = rights::allowing(Engine::new(reopen::store(&data), providers()).unwrap());
    assert!(unsent(&engine, &id));
    assert!(
        data.join("attachments")
            .join(&thread_id)
            .join(&id)
            .is_file()
    );
    send(
        &engine,
        &Caller::Desktop,
        &thread_id,
        "m1",
        "say hi",
        &[&id],
    )
    .unwrap();
    assert!(!unsent(&engine, &id));
    engine.shutdown();
}

static START_NOW: AtomicI64 = AtomicI64::new(1_750_000_000_000);

fn start_clock() -> i64 {
    START_NOW.load(Ordering::SeqCst)
}

#[test]
fn the_sweep_at_start_removes_old_unsent_images_and_what_lost_its_file_or_row() {
    let day = i64::try_from(UNSENT_MAX_AGE.as_millis()).unwrap();
    let tmp = tempdir().unwrap();
    let data = tmp.path().join("data");
    let folder = tmp.path().join("repo");
    fs::create_dir_all(&folder).unwrap();
    let png = images::png(5, 5);
    let open = || {
        let store = Store::open_with(&data, LockBy::Cli, start_clock).unwrap();
        rights::allowing(Engine::new(store, providers()).unwrap())
    };

    let (t, old, owned, recent, lost_file, removed_thread_file) = {
        let engine = open();
        let project = engine.add_project(&folder).unwrap();
        let t = thread(&engine, &project.id, Agent::Codex);
        let gone = thread(&engine, &project.id, Agent::Codex);
        let old = add_ok(&engine, &t.id, "old.png", &png);
        let owned = add_ok(&engine, &t.id, "owned.png", &png);
        send(&engine, &Caller::Desktop, &t.id, "m1", "say hi", &[&owned]).unwrap();
        wait_message(&engine, "m1", MessageState::Completed);
        let lost_file = add_ok(&engine, &t.id, "lost.png", &png);
        let gone_file = add_ok(&engine, &gone.id, "gone.png", &png);
        let removed_thread_file = data.join("attachments").join(&gone.id).join(&gone_file);
        assert!(removed_thread_file.is_file());
        // Removing a thread removes its images, rows and files.
        engine.remove_thread(&gone.id).unwrap();
        assert!(!removed_thread_file.exists());
        assert!(!data.join("attachments").join(&gone.id).exists());

        START_NOW.fetch_add(day + 1, Ordering::SeqCst);
        let recent = add_ok(&engine, &t.id, "recent.png", &png);
        engine.shutdown();
        (t, old, owned, recent, lost_file, removed_thread_file)
    };

    // A file without a row, and a row without a file.
    let dir = data.join("attachments").join(&t.id);
    fs::write(dir.join("0123456789abcdef0123456789abcdef"), b"orphan").unwrap();
    fs::write(data.join("attachments").join("stray"), b"stray").unwrap();
    fs::remove_file(dir.join(&lost_file)).unwrap();
    START_NOW.fetch_add(1_000, Ordering::SeqCst);

    let engine = open();
    let row = |id: &str| engine.with_store(|s| s.attachment(id)).unwrap();
    assert!(row(&old).is_none(), "an old unsent image goes");
    assert!(!dir.join(&old).exists());
    assert!(row(&owned).is_some(), "an image a message carries stays");
    assert!(dir.join(&owned).is_file());
    assert!(row(&recent).is_some(), "a recent unsent image stays");
    assert!(dir.join(&recent).is_file());
    assert!(row(&lost_file).is_none(), "a row without a file goes");
    assert!(!dir.join("0123456789abcdef0123456789abcdef").exists());
    assert!(!data.join("attachments").join("stray").exists());
    assert!(!removed_thread_file.exists());
    let mut left: Vec<String> = files_under(&data.join("attachments"))
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    left.sort();
    let mut expected = vec![owned.clone(), recent.clone()];
    expected.sort();
    assert_eq!(left, expected);
    engine.shutdown();
}

static HOURLY_NOW: AtomicI64 = AtomicI64::new(1_760_000_000_000);

fn hourly_clock() -> i64 {
    HOURLY_NOW.load(Ordering::SeqCst)
}

#[test]
fn old_unsent_images_are_swept_while_the_engine_runs() {
    let day = i64::try_from(UNSENT_MAX_AGE.as_millis()).unwrap();
    let s = setup_with(Some(hourly_clock));
    let t = thread(&s.engine, &s.project.id, Agent::Codex);
    let png = images::png(5, 5);
    let old = add_ok(&s.engine, &t.id, "old.png", &png);
    let kept = add_ok(&s.engine, &t.id, "kept.png", &png);
    send(&s.engine, &Caller::Desktop, &t.id, "m1", "say hi", &[&kept]).unwrap();
    wait_message(&s.engine, "m1", MessageState::Completed);

    HOURLY_NOW.fetch_add(day + 1, Ordering::SeqCst);
    let fresh = add_ok(&s.engine, &t.id, "fresh.png", &png);
    s.engine
        .set_attachment_sweep_every(Duration::from_millis(30));

    let path = s.data.join("attachments").join(&t.id).join(&old);
    let deadline = Instant::now() + WAIT;
    while path.exists()
        || s.engine
            .with_store(|st| st.attachment(&old))
            .unwrap()
            .is_some()
    {
        assert!(
            Instant::now() < deadline,
            "the old unsent image was not swept"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    for id in [&kept, &fresh] {
        assert!(
            s.engine
                .with_store(|st| st.attachment(id))
                .unwrap()
                .is_some()
        );
        assert!(s.data.join("attachments").join(&t.id).join(id).is_file());
    }
}
