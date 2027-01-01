//! The fabric against a device without hardware, over the real mDNS and UDP of this computer.
//!
//! On a Mac with its firewall on, every new session takes some 10 s: Bonjour lists the link-local address of the loopback
//! interface first, and the firewall drops what an unsigned program receives there.

mod device;

use std::path::Path;
use std::time::{Duration, Instant};

use device::{Device, Fate, PRODUCT_ID};
use mf_bundle::{OtaEnvelope, OtaKind};
use mf_matter::{Fabric, NodeId, PushState};

/// The device goes back after 0.3 s, if it does.
const TRIAL: Duration = Duration::from_secs(2);

fn open(dir: &Path) -> Fabric {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("off"))
        .is_test(true)
        .try_init();
    Fabric::open_with(dir, TRIAL).unwrap()
}

/// A signed firmware image: what is in it does not matter to anyone here.
fn update(version: u32, len: usize) -> Vec<u8> {
    let mut firmware: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    firmware[0] = 0xE9;
    OtaEnvelope {
        kind: OtaKind::Firmware,
        ota_seq: version,
        chip_id: 13,
        product_id: 0x9000,
        fw_stdlib_fp: [0; 8],
        fw_cluster_mask: 0,
        firmware,
        logic: Vec::new(),
    }
    .encode_signed(&mf_bundle::generate_keypair())
    .unwrap()
}

/// Every state the push went through, each once.
fn push(fabric: &Fabric, node: NodeId, payload: Vec<u8>) -> Vec<PushState> {
    let id = fabric.push(node, payload).unwrap();
    let start = Instant::now();
    let mut states = Vec::new();
    loop {
        let state = fabric.push_state(id).unwrap();
        if states.last() != Some(&state) {
            states.push(state.clone());
        }
        if state.is_final() {
            return states;
        }
        assert!(start.elapsed() < Duration::from_secs(180), "{states:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_device_joins_and_takes_updates() {
    let device = Device::start("Test lamp");
    let dir = tempfile::tempdir().unwrap();
    let fabric = open(dir.path());

    assert!(fabric.pair("34970112333", None).is_err(), "mistyped");
    let node = fabric.pair(&device.code, None).unwrap();
    assert_eq!(node.name, "Test lamp");
    let status = fabric.status(node.id).unwrap();
    assert_eq!((status.version, status.product_id), (1, PRODUCT_ID));
    assert!(!status.updating);

    // It arrives unchanged
    let payload = update(2, 300_000);
    let states = push(&fabric, node.id, payload.clone());
    assert_eq!(states.last(), Some(&PushState::Done), "{states:?}");
    for expected in [PushState::Installing, PushState::Checking] {
        assert!(states.contains(&expected), "{states:?}");
    }
    let percents = states
        .iter()
        .filter(|s| matches!(s, PushState::Downloading { .. }));
    assert!(percents.count() > 3, "{states:?}");
    assert!(device.downloaded() == payload);
    assert_eq!(fabric.status(node.id).unwrap().version, 2);

    // What the device would not take is not sent
    let e = fabric.push(node.id, update(2, 1000)).unwrap_err();
    assert!(e.to_string().contains("only accepts newer"), "{e:#}");
    assert!(fabric.push(node.id, b"logic".to_vec()).is_err());
    assert!(fabric.push(node.id + 1, update(3, 1000)).is_err());

    // A refused update does not stand in the way of the next one
    device.set_fate(Fate::Refuse);
    let states = push(&fabric, node.id, update(3, 100_000));
    let Some(PushState::Failed(why)) = states.last() else {
        panic!("{states:?}");
    };
    assert!(
        why.contains("at 5") && why.contains("the download"),
        "{why}"
    );

    device.set_fate(Fate::RollBack);
    let states = push(&fabric, node.id, update(3, 1000));
    let back = PushState::RolledBack { running: 2 };
    assert_eq!(states.last(), Some(&back), "{states:?}");

    // After a restart we are the same controller
    device.set_fate(Fate::Install);
    drop(fabric);
    let fabric = open(dir.path());
    assert_eq!(fabric.nodes(), std::slice::from_ref(&node));
    let states = push(&fabric, node.id, update(4, 1000));
    assert_eq!(states.last(), Some(&PushState::Done), "{states:?}");
}

#[test]
fn a_device_lets_other_apps_in() {
    let device = Device::start("Shared lamp");
    let (ours, theirs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let fabric = open(ours.path());
    let node = fabric.pair(&device.code, None).unwrap().id;
    let other = open(theirs.path());

    assert!(fabric.open_pairing(node, 2).is_err(), "too short");
    let window = fabric.open_pairing(node, 3).unwrap();
    let e = fabric.open_pairing(node, 3).unwrap_err();
    assert!(e.to_string().contains("open already"), "{e:#}");
    fabric.close_pairing(node).unwrap();
    fabric.close_pairing(node).unwrap();
    assert!(other.pair(&window.qr, None).is_err(), "closed");

    // Every window has its own code, and either form of it will do
    let guest = {
        let window = fabric.open_pairing(node, 3).unwrap();
        other.pair(&window.qr, Some("Lamp of a guest")).unwrap()
    };
    assert_eq!(guest.name, "Lamp of a guest");
    let ours_on = |fabric: &Fabric, node| -> Vec<bool> {
        let apps = fabric.paired_with(node).unwrap();
        apps.iter().map(|app| app.ours).collect()
    };
    assert_eq!(ours_on(&fabric, node), [true, false]);
    assert_eq!(ours_on(&other, guest.id), [false, true]);

    // Leaving one fabric leaves the other alone, and the device can come back
    other.remove(guest.id).unwrap();
    assert!(other.nodes().is_empty());
    assert_eq!(ours_on(&fabric, node), [true]);
    let window = fabric.open_pairing(node, 3).unwrap();
    let again = other.pair(&window.manual_code, None).unwrap();
    assert!(again.id > guest.id);
}

/// 11 digits fit one device in 16, and the wrong one can be the first to be found.
#[test]
fn a_code_finds_its_device_behind_another() {
    let other = Device::start("Other lamp");
    let device = other.start_lookalike("Right lamp", Duration::from_secs(5));
    let dir = tempfile::tempdir().unwrap();
    let node = open(dir.path()).pair(&device.code, None).unwrap();
    assert_eq!(node.name, "Right lamp");
}

#[test]
fn a_flashed_device_joins_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let fabric = open(dir.path());
    assert!(fabric.provision("nonsense", "Lamp").is_err());
    let flashed = fabric.provision("AA:BB:CC:DD:EE:FF", "Desk lamp").unwrap();
    assert!(!fabric.nodes()[0].joined);

    let _device = Device::start_provisioned("Flashed lamp", flashed.identity);
    let start = Instant::now();
    while !fabric.nodes()[0].joined {
        assert!(start.elapsed() < Duration::from_secs(180));
        std::thread::sleep(Duration::from_millis(200));
    }
    let node = &fabric.nodes()[0];
    assert_eq!((node.id, &*node.name), (flashed.id, "Desk lamp"));
    let status = fabric.status(node.id).unwrap();
    assert_eq!(status.product_name, "Flashed lamp");
    let states = push(&fabric, node.id, update(2, 1000));
    assert_eq!(states.last(), Some(&PushState::Done), "{states:?}");
    fabric.remove(node.id).unwrap();
    assert!(fabric.nodes().is_empty());
}
