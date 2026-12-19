use std::rc::Rc;

use crate::device::{Bus, Clock, Link, Mode};
use crate::flasher::{FlashError, Flasher, Installed, Progress, State};
use crate::images::{FIXED, Image, STOCK};
use crate::proto::{self, APP_SIZE, AppVersion, BLOCK, Sizes, UPDATE_SIZES, cmd};
use crate::sim::{Faults, Running, Sim, SimClock, slot_table_bytes};

struct Run {
    result: Result<AppVersion, FlashError>,
    log: Vec<String>,
    progress: Vec<Progress>,
}

fn install(sim: &mut Sim, clock: &SimClock, image: &Image) -> Run {
    let mut log = Vec::new();
    let mut progress = Vec::new();
    let result = Flasher {
        bus: sim,
        clock,
        log: &mut |s: &str| log.push(s.to_string()),
        progress: &mut |p| progress.push(p),
    }
    .install(image);
    Run { result, log, progress }
}

fn status(sim: &mut Sim, clock: &SimClock) -> Result<State, FlashError> {
    Flasher { bus: sim, clock, log: &mut |_: &str| {}, progress: &mut |_| {} }.status()
}

fn setup(app: &Image, faults: Faults) -> (Sim, Rc<SimClock>) {
    let clock = Rc::new(SimClock::new());
    let sim = Sim::new(clock.clone(), app.bytes);
    sim.st.borrow_mut().faults = faults;
    (sim, clock)
}

fn count(sim: &Sim, c: u8) -> usize {
    sim.st.borrow().sent.iter().filter(|&&b| b == c).count()
}

fn fixed() -> AppVersion {
    AppVersion { version: 0x0234, patch_level: Some(1) }
}

fn assert_holds(sim: &Sim, image: &Image) {
    assert_eq!(sim.slot(), proto::expected_slot(image.bytes));
    assert_eq!(sim.record(), proto::expected_record(image.bytes));
    assert_eq!(sim.st.borrow().program_errors, 0);
}

#[test]
fn fixes_a_stock_mouse() {
    let (mut sim, clock) = setup(&STOCK, Faults::default());
    assert_eq!(status(&mut sim, &clock), Ok(State::App(AppVersion { version: 0x0234, patch_level: None })));
    let run = install(&mut sim, &clock, &FIXED);
    assert_eq!(run.result, Ok(fixed()), "{:#?}", run.log);
    assert_eq!(sim.running(), Running::App(Some(1)));
    assert_holds(&sim, &FIXED);
    assert_eq!((count(&sim, 0x40), count(&sim, 0x42), count(&sim, 0x01)), (1, 1, 1));
    assert_eq!(status(&mut sim, &clock), Ok(State::App(fixed())));
    assert_eq!(run.progress.first(), Some(&Progress::SwitchingToUpdateMode));
    assert_eq!(run.progress.last(), Some(&Progress::Restarting));
    let f: Vec<f32> = run.progress.iter().map(|p| p.fraction()).collect();
    assert!(f.windows(2).all(|w| w[0] <= w[1]), "progress goes backwards: {f:?}");
}

#[test]
fn verify_names_the_image_and_changes_nothing() {
    for (image, name) in [(&STOCK, STOCK.name), (&FIXED, FIXED.name)] {
        let (mut sim, clock) = setup(image, Faults::default());
        let r = Flasher { bus: &mut sim, clock: &*clock, log: &mut |_: &str| {}, progress: &mut |_| {} }.verify();
        let crc = proto::stm32_crc(&proto::expected_slot(image.bytes));
        assert_eq!(r, Ok(Installed { image: Some(name), crc, record_ok: true }));
        assert_eq!(sim.running(), Running::App(image.patch_level));
        assert_eq!((count(&sim, 0x40), count(&sim, 0x41), count(&sim, 0x42)), (0, 0, 0));
        assert_holds(&sim, image);
    }
}

#[test]
fn puts_the_original_back_and_reinstalls_the_fix() {
    let (mut sim, clock) = setup(&FIXED, Faults::default());
    assert_eq!(install(&mut sim, &clock, &STOCK).result, Ok(AppVersion { version: 0x0234, patch_level: None }));
    assert_eq!(sim.running(), Running::App(None));
    assert_holds(&sim, &STOCK);
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Ok(fixed()));
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Ok(fixed()));
    assert_holds(&sim, &FIXED);
}

#[test]
fn commits_only_after_the_whole_slot_reads_back_right() {
    let (mut sim, clock) = setup(&STOCK, Faults { corrupt_block: Some((30, 99)), ..Faults::default() });
    let run = install(&mut sim, &clock, &FIXED);
    assert!(matches!(run.result, Err(FlashError::Failed(_))), "{:?}", run.result);
    assert_eq!(count(&sim, 0x42), 0, "never commit a slot that read back wrong");
    assert_eq!(count(&sim, 0x01), 0);
    assert_eq!(sim.st.borrow().erases, 3);
    assert_eq!(sim.running(), Running::Update);
    sim.replug(false);
    assert_eq!(sim.running(), Running::Basic, "an unplug after a failed update starts the backup firmware");
}

#[test]
fn retries_a_bad_write_and_finishes() {
    for faults in [
        Faults { corrupt_block: Some((12, 1)), ..Faults::default() },
        Faults { zero_ack_block: Some((50, 2)), ..Faults::default() },
        Faults { drop_ack_block: Some((0, 1)), ..Faults::default() },
    ] {
        let (mut sim, clock) = setup(&STOCK, faults);
        let run = install(&mut sim, &clock, &FIXED);
        assert_eq!(run.result, Ok(fixed()), "{:#?}", run.log);
        assert!(sim.st.borrow().erases >= 2);
        assert_holds(&sim, &FIXED);
    }
}

#[test]
fn an_unplug_mid_write_never_leaves_a_dead_mouse() {
    for as_io in [false, true] {
        let faults = Faults { unplug_at_block: Some(40), unplug_shows_as_io_error: as_io, ..Faults::default() };
        let (mut sim, clock) = setup(&STOCK, faults);
        let run = install(&mut sim, &clock, &FIXED);
        assert_eq!(run.result, Err(FlashError::Disconnected), "unplug reported as an I/O error: {as_io}");
        sim.replug(false);
        assert_eq!(sim.running(), Running::Basic);
        sim.st.borrow_mut().faults = Faults::default();
        assert_eq!(status(&mut sim, &clock), Ok(State::Basic));
        assert_eq!(install(&mut sim, &clock, &FIXED).result, Ok(fixed()));
        assert_holds(&sim, &FIXED);
    }
}

#[test]
fn a_transfer_error_with_the_mouse_still_there_is_not_called_a_disconnect() {
    let (mut sim, clock) = setup(&STOCK, Faults { transfer_error_at_block: Some(20), ..Faults::default() });
    let run = install(&mut sim, &clock, &FIXED);
    assert!(matches!(run.result, Err(FlashError::Device(_))), "{:?}", run.result);
    assert_eq!(sim.running(), Running::Update);
    assert_eq!(count(&sim, 0x42), 0);
}

#[test]
fn recovers_a_mouse_started_in_update_mode() {
    let (mut sim, clock) = setup(&STOCK, Faults { unplug_at_block: Some(3), ..Faults::default() });
    let _ = install(&mut sim, &clock, &FIXED);
    sim.st.borrow_mut().faults = Faults::default();
    sim.replug(true);
    assert_eq!(status(&mut sim, &clock), Ok(State::Update));
    assert_eq!(install(&mut sim, &clock, &STOCK).result, Ok(AppVersion { version: 0x0234, patch_level: None }));
    assert_holds(&sim, &STOCK);
}

#[test]
fn backup_firmware_that_will_not_switch_is_reported_without_changes() {
    let (mut sim, clock) = setup(&STOCK, Faults { unplug_at_block: Some(5), ..Faults::default() });
    let _ = install(&mut sim, &clock, &FIXED);
    sim.replug(false);
    sim.st.borrow_mut().faults = Faults { basic_ignores_enter: true, ..Faults::default() };
    let erases = sim.st.borrow().erases;
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Err(FlashError::NoUpdateMode));
    assert_eq!(sim.st.borrow().erases, erases);
}

#[test]
fn refuses_unknown_firmware_versions_before_touching_anything() {
    let (mut sim, clock) = setup(&STOCK, Faults { app_version: Some(0x0235), ..Faults::default() });
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Err(FlashError::Unsupported("2.53".into())));
    assert_eq!(sim.st.borrow().sent, vec![0x10]);
    assert_eq!(sim.running(), Running::App(None));
    let other = Sizes { input: 64, output: 64, feature: 64 };
    let (mut sim, clock) = setup(&STOCK, Faults { app_sizes: Some(other), ..Faults::default() });
    assert!(matches!(install(&mut sim, &clock, &FIXED).result, Err(FlashError::NotRecognised(_))));
    assert!(sim.st.borrow().sent.is_empty());
}

#[test]
fn refuses_an_unfamiliar_update_mode_and_restarts_the_old_firmware() {
    let mut moved = slot_table_bytes();
    moved[24..28].copy_from_slice(&0x0800_B000u32.to_le_bytes());
    let mut bad_product = slot_table_bytes();
    bad_product[40] ^= 1;
    let cases = [
        Faults { slot_table: Some(moved), ..Faults::default() },
        Faults { slot_table: Some(bad_product), ..Faults::default() },
        Faults { slot_table: Some(vec![0; 10]), ..Faults::default() },
        Faults { update_sizes: Some(Sizes { feature: 1024, ..UPDATE_SIZES }), ..Faults::default() },
    ];
    for faults in cases {
        let (mut sim, clock) = setup(&STOCK, faults);
        let run = install(&mut sim, &clock, &FIXED);
        assert!(matches!(run.result, Err(FlashError::NotRecognised(_))), "{:?}", run.result);
        assert_eq!(sim.st.borrow().erases, 0);
        assert_eq!(sim.st.borrow().blocks_written, 0);
        clock.sleep_ms(5000);
        assert_eq!(sim.running(), Running::App(None));
        assert_holds(&sim, &STOCK);
    }
}

#[test]
fn an_erase_that_leaves_the_old_record_is_never_written_over() {
    let (mut sim, clock) = setup(&STOCK, Faults { erase_skips_record: true, ..Faults::default() });
    let run = install(&mut sim, &clock, &FIXED);
    assert!(matches!(run.result, Err(FlashError::Failed(_))), "{:?}", run.result);
    assert_eq!(sim.st.borrow().blocks_written, 0);
    assert_eq!(count(&sim, 0x42), 0);
    sim.replug(false);
    assert_ne!(sim.running(), Running::Dead);
}

#[test]
fn a_bad_checksum_record_is_erased_instead_of_restarting_into_it() {
    let (mut sim, clock) = setup(&STOCK, Faults { finish_writes_bad_record: true, ..Faults::default() });
    let run = install(&mut sim, &clock, &FIXED);
    assert!(matches!(run.result, Err(FlashError::Failed(_))), "{:?}", run.result);
    assert_eq!(count(&sim, 0x01), 0);
    assert_eq!(sim.record(), [0xFF; 8]);
    sim.replug(false);
    assert_eq!(sim.running(), Running::Basic);
}

#[test]
fn reports_a_mouse_that_will_not_switch_and_a_missing_mouse() {
    let (mut sim, clock) = setup(&STOCK, Faults { ignore_enter: true, ..Faults::default() });
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Err(FlashError::NoUpdateMode));
    assert_eq!(sim.st.borrow().erases, 0);
    sim.st.borrow_mut().running = Running::Dead;
    assert_eq!(status(&mut sim, &clock), Ok(State::NotFound));
    assert_eq!(install(&mut sim, &clock, &FIXED).result, Err(FlashError::NotFound));
}

fn load_with(packets: impl Fn(usize, &[u8]) -> Vec<u8>, image: &[u8]) -> u32 {
    let clock = Rc::new(SimClock::new());
    let mut sim = Sim::new(clock.clone(), STOCK.bytes);
    sim.replug(true);
    let mut link: Box<dyn Link> = sim.open(Mode::Update).unwrap();
    link.write(&cmd::erase(2)).unwrap();
    for i in 0..proto::block_count(image) {
        link.set_feature(&packets(i, image)).unwrap();
    }
    link.drain().unwrap();
    link.write(&cmd::finish(2)).unwrap();
    let r = link.read(1000).unwrap().unwrap();
    u32::from_le_bytes(r[..4].try_into().unwrap())
}

#[test]
fn block_layout_matches_the_bootloader_and_the_old_layout_reproduces_the_brick() {
    let p = proto::block_packet(2, 3, STOCK.bytes);
    assert_eq!(p.len(), 524);
    assert_eq!(&p[..12], &[0x41, 0x00, 0x02, 0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00]);
    assert_eq!(&p[12..], &STOCK.bytes[3 * BLOCK..4 * BLOCK]);
    assert_eq!(load_with(|i, img| proto::block_packet(2, i, img), STOCK.bytes), 0x66B6_0871);
    let old = |i: usize, img: &[u8]| {
        let mut chunk = img[i * BLOCK..((i + 1) * BLOCK).min(img.len())].to_vec();
        chunk.resize(BLOCK, 0);
        let mut p = vec![0x41, 0x00, 0x02];
        p.extend_from_slice(&((i * BLOCK) as u32).to_le_bytes());
        p.extend_from_slice(&(BLOCK as u32).to_le_bytes());
        p.extend_from_slice(&chunk);
        p.resize(524, 0);
        p
    };
    assert_eq!(load_with(old, STOCK.bytes), 0x2683_4E53);
}

#[test]
fn expected_slot_is_the_padded_image() {
    let s = proto::expected_slot(FIXED.bytes);
    assert_eq!(s.len(), APP_SIZE as usize);
    assert_eq!(&s[..FIXED.bytes.len()], FIXED.bytes);
    let pad = proto::block_count(FIXED.bytes) * BLOCK;
    assert!(s[FIXED.bytes.len()..pad].iter().all(|&b| b == 0));
    assert!(s[pad..].iter().all(|&b| b == 0xFF));
}

#[test]
fn version_reply_parsing() {
    let mut r = vec![0x34, 0x02, b'R', b'F', 0x01];
    r.resize(32, 0);
    assert_eq!(AppVersion::parse(&r), Some(fixed()));
    r[2] = 0;
    assert_eq!(AppVersion::parse(&r), Some(AppVersion { version: 0x0234, patch_level: None }));
    assert_eq!(AppVersion::parse(&r).unwrap().text(), "2.52");
    assert_eq!(AppVersion::parse(&[0x34]), None);
}
