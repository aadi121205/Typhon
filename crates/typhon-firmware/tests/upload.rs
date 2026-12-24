//! Uploads to the simulated bootloader.

use std::path::PathBuf;
use typhon_firmware::apj::Apj;
use typhon_firmware::bootloader::*;
use typhon_firmware::ports::{PortInfo, PortKind};
use typhon_firmware::sim::*;
use typhon_firmware::CancelToken;

fn firmware(board_id: u32, size: usize) -> Apj {
    Apj {
        board_id,
        board_revision: None,
        summary: None,
        description: None,
        version: None,
        git_identity: None,
        image: (0..size).map(|i| (i * 31 % 251) as u8).collect(),
        extf_image: Vec::new(),
        image_maxsize: None,
        signed: false,
    }
}

fn in_bootloader(id: u32) -> SimBoard {
    let board = SimBoard::new(id);
    board.state().mode = Mode::Bootloader;
    board
}

fn upload_with(
    board: &SimBoard,
    apj: &Apj,
    options: &UploadOptions,
) -> Result<UploadReport, FlashError> {
    let mut bl = Bootloader::connect(board.port()).unwrap();
    bl.upload(apj, options, &mut |_| {}, &CancelToken::new())
}

fn upload(board: &SimBoard, apj: &Apj) -> Result<UploadReport, FlashError> {
    upload_with(board, apj, &UploadOptions::default())
}

fn old_firmware_intact(board: &SimBoard) -> bool {
    let b = board.state();
    b.erase_count == 0 && b.flash.iter().all(|&x| x == 0xaa)
}

#[test]
fn uploads_and_verifies() {
    // Sizes around block and word boundaries, and the full flash.
    for size in [1, 32, 251, 252, 253, 100_003, 128 * 1024] {
        let board = in_bootloader(140);
        let apj = firmware(140, size);
        let mut stages = Vec::new();
        let mut bl = Bootloader::connect(board.port()).unwrap();
        let report = bl
            .upload(
                &apj,
                &UploadOptions {
                    boot_delay: Some(3),
                    flash_baud: Some(921_600),
                    ..Default::default()
                },
                &mut |p| {
                    assert!((0.0..=1.0).contains(&p.fraction));
                    if stages.last() != Some(&p.stage) {
                        stages.push(p.stage);
                    }
                },
                &CancelToken::new(),
            )
            .unwrap();
        assert!(report.reboot_confirmed);
        assert_eq!(
            stages,
            [Stage::Erase, Stage::Program, Stage::Verify, Stage::Reboot]
        );
        let b = board.state();
        assert_eq!(&b.flash[..size], &apj.image[..]);
        assert!(b.flash[size..].iter().all(|&x| x == 0xff));
        assert_eq!((b.mode, b.boot_delay), (Mode::Autopilot, Some(3)));
    }
}

#[test]
fn chip_details_are_optional() {
    let board = in_bootloader(140);
    let mut bl = Bootloader::connect(board.port()).unwrap();
    let chip = bl.chip_info().unwrap();
    assert_eq!(chip.serial.as_deref(), Some("112233001122330411223308"));
    assert_eq!(chip.family.as_deref(), Some("STM32H7[4|5]x"));
    assert_eq!(chip.bootloader_version, None);
    assert!(!chip.has_1mb_flaw());
    // The connection still works afterwards.
    bl.upload(
        &firmware(140, 1000),
        &UploadOptions::default(),
        &mut |_| {},
        &CancelToken::new(),
    )
    .unwrap();
}

#[test]
fn old_protocols() {
    for protocol in 2..=4 {
        let board = in_bootloader(9);
        board.state().protocol = protocol;
        let apj = firmware(9, 5000);
        upload(&board, &apj).unwrap();
        assert_eq!(board.state().flash[..5000], apj.image[..]);
    }
    let board = in_bootloader(9);
    board.state().protocol = 2;
    board.state().fault = Some(Fault::CorruptByte(300));
    let e = upload(&board, &firmware(9, 5000)).unwrap_err();
    assert!(
        matches!(e.cause, BootloaderError::VerifyMismatch { offset: 252 }),
        "{e}"
    );
    board.state().protocol = 6;
    assert!(matches!(
        Bootloader::connect(board.port()),
        Err(BootloaderError::UnsupportedProtocol(6))
    ));
}

#[test]
fn refuses_the_wrong_board() {
    let board = in_bootloader(140);
    let apj = firmware(9, 1000);
    let e = upload(&board, &apj).unwrap_err();
    assert!(matches!(
        e.cause,
        BootloaderError::WrongBoard {
            board: 140,
            firmware: 9
        }
    ));
    assert_eq!(e.board, BoardState::Unchanged);
    assert!(old_firmware_intact(&board));
    let force = UploadOptions {
        force_wrong_board: true,
        ..Default::default()
    };
    upload_with(&board, &apj, &force).unwrap();

    // Force does not override the size check.
    let board = in_bootloader(140);
    let e = upload_with(&board, &firmware(9, 128 * 1024 + 1), &force).unwrap_err();
    assert!(matches!(e.cause, BootloaderError::TooLarge { .. }));
    assert!(old_firmware_intact(&board));
    // Listed as compatible, so no force needed.
    upload(&in_bootloader(33), &firmware(9, 1000)).unwrap();
}

#[test]
fn failures_report_what_is_left_on_the_board() {
    use BoardState::*;
    type Check = fn(&BootloaderError) -> bool;
    let cases: [(Fault, BoardState, Check); 9] = [
        (Fault::EraseRefused, Unchanged, |e| {
            matches!(e, BootloaderError::Invalid(_))
        }),
        (Fault::EraseFails, NoFirmware, |e| {
            matches!(e, BootloaderError::Failed(_))
        }),
        (Fault::EraseHangs, NoFirmware, |e| {
            matches!(e, BootloaderError::Timeout(_))
        }),
        (Fault::SilentAtBlock(3), NoFirmware, |e| {
            matches!(e, BootloaderError::Timeout(_))
        }),
        (Fault::LoseSyncAtBlock(3), NoFirmware, |e| {
            matches!(e, BootloaderError::LostSync(0x55))
        }),
        (Fault::FailAtBlock(0), NoFirmware, |e| {
            matches!(e, BootloaderError::Failed(_))
        }),
        (Fault::UnplugAtBlock(3), NoFirmware, |e| {
            matches!(e, BootloaderError::Port(_))
        }),
        (Fault::CorruptByte(4000), NoFirmware, |e| {
            matches!(e, BootloaderError::CrcMismatch { .. })
        }),
        (Fault::RebootFails, NoFirmware, |e| {
            matches!(e, BootloaderError::Failed(_))
        }),
    ];
    for (fault, left, check) in cases {
        let board = in_bootloader(140);
        board.state().fault = Some(fault);
        let e = upload(&board, &firmware(140, 5000)).unwrap_err();
        assert!(check(&e.cause) && e.board == left, "{fault:?}: {e:?}");
        assert_eq!(
            e.to_string().contains("no working firmware"),
            left == NoFirmware
        );
        assert_eq!(board.state().bootable(), left == Unchanged, "{fault:?}");
        // Trying again after the fault is gone recovers the board.
        board.state().fault = None;
        board.state().plugged_in = true;
        upload(&board, &firmware(140, 5000)).unwrap();
        assert!(board.state().bootable());
    }
}

#[test]
fn lost_reboot_acknowledgement_is_not_a_failure() {
    let board = in_bootloader(140);
    board.state().fault = Some(Fault::UnplugAtReboot);
    let report = upload(&board, &firmware(140, 5000)).unwrap();
    assert!(!report.reboot_confirmed);
    assert!(board.state().bootable());
}

#[test]
fn cancelling() {
    let cancel_at = |stage: Stage| {
        let board = in_bootloader(140);
        let cancel = CancelToken::new();
        let trigger = cancel.clone();
        let mut bl = Bootloader::connect(board.port()).unwrap();
        let result = bl.upload(
            &firmware(140, 50_000),
            &UploadOptions::default(),
            &mut |p| {
                if p.stage == stage && p.fraction >= 0.3 {
                    trigger.cancel();
                }
            },
            &cancel,
        );
        (board, result)
    };
    for stage in [Stage::Erase, Stage::Program] {
        let (board, result) = cancel_at(stage);
        let e = result.unwrap_err();
        assert!(matches!(e.cause, BootloaderError::Cancelled));
        assert_eq!(e.board, BoardState::NoFirmware);
        assert!(e.to_string().contains("no working firmware"));
        assert!(!board.state().bootable());
    }
    // Too late to be useful: the firmware is complete, so finish.
    let (board, result) = cancel_at(Stage::Verify);
    result.unwrap();
    assert!(board.state().bootable());

    let board = in_bootloader(140);
    let cancel = CancelToken::new();
    cancel.cancel();
    let mut bl = Bootloader::connect(board.port()).unwrap();
    let e = bl
        .upload(
            &firmware(140, 500),
            &UploadOptions::default(),
            &mut |_| {},
            &cancel,
        )
        .unwrap_err();
    assert_eq!(e.board, BoardState::Unchanged);
    assert!(old_firmware_intact(&board));
}

#[test]
fn external_flash() {
    let new = || {
        let board = in_bootloader(1060);
        board.state().external_flash = vec![0; 2 << 20];
        board
    };
    // Some boards keep everything in external flash. 25 sectors make the percentages pass through 0x10-0x13.
    let mut apj = firmware(1060, 0);
    apj.extf_image = firmware(0, 25 * 65_536 - 1).image;
    let board = new();
    upload(&board, &apj).unwrap();
    assert_eq!(
        board.state().external_flash[..apj.extf_image.len()],
        apj.extf_image[..]
    );
    assert_eq!(board.state().erase_count, 0);

    apj.image = firmware(0, 1000).image;
    for (fault, crc) in [
        (Fault::CorruptExternalByte(70_000), true),
        (Fault::ExternalEraseFails, false),
    ] {
        let board = new();
        board.state().fault = Some(fault);
        let e = upload(&board, &apj).unwrap_err();
        let expected = match e.cause {
            BootloaderError::CrcMismatch { .. } => crc,
            BootloaderError::Failed(_) => !crc,
            _ => false,
        };
        assert!(expected && e.board == BoardState::NoFirmware, "{e:?}");
        assert_eq!(board.state().erase_count, 0, "internal flash is left alone");
    }
    let board = in_bootloader(1060);
    let e = upload(&board, &apj).unwrap_err();
    assert!(matches!(
        e.cause,
        BootloaderError::TooLarge { available: 0, .. }
    ));
    assert_eq!(e.board, BoardState::Unchanged);
}

#[test]
fn verify_only() {
    let board = in_bootloader(140);
    let apj = firmware(140, 5000);
    let mut bl = Bootloader::connect(board.port()).unwrap();
    assert!(matches!(
        bl.verify(&apj, &mut |_| {}),
        Err(BootloaderError::CrcMismatch { .. })
    ));
    assert!(old_firmware_intact(&board));
}

fn run(
    host: &mut SimHost,
    target: &Target,
    find: &FindOptions,
) -> Result<UploadReport, FlashError> {
    let apj = firmware(140, 5000);
    flash(
        host,
        target,
        &apj,
        find,
        &UploadOptions::default(),
        &mut |_| {},
        &CancelToken::new(),
    )
}

fn acm(n: u32) -> Target {
    Target::Port(PathBuf::from(format!("/dev/ttyACM{n}")))
}

#[test]
fn reboots_a_running_autopilot_and_follows_it() {
    let mut host = SimHost::new(SimBoard::new(140));
    // A second vehicle's bootloader is plugged in elsewhere and must not be touched.
    let mut other = PortInfo::new("/dev/ttyACM7");
    other.kind = PortKind::Bootloader;
    other.usb_path = Some("1-3".into());
    host.others.push(other);
    run(&mut host, &acm(0), &FindOptions::default()).unwrap();
    assert_eq!(host.opened_others, 0);
    assert!(
        host.list().iter().any(|p| p.path.ends_with("ttyACM1")),
        "the port was renumbered"
    );
    assert!(host.board.state().bootable());
}

#[test]
fn autopilot_that_does_not_reboot() {
    let mut host = SimHost::new(SimBoard::new(140));
    host.board.state().accepts_reboot = false;
    let e = run(&mut host, &acm(0), &FindOptions::default()).unwrap_err();
    assert!(matches!(e.cause, BootloaderError::NotFound));
    assert_eq!(e.board, BoardState::Unchanged);
    assert!(old_firmware_intact(&host.board));
}

#[test]
fn waits_for_a_board_to_be_plugged_in() {
    let mut host = SimHost::new(SimBoard::new(140));
    host.plug_in_at = std::time::Duration::from_secs(12);
    run(&mut host, &Target::NextPlugged, &FindOptions::default()).unwrap();
    // One that was there all along is not "next".
    let mut host = SimHost::new(SimBoard::new(140));
    assert!(run(&mut host, &Target::NextPlugged, &FindOptions::default()).is_err());
    assert!(old_firmware_intact(&host.board));
}

#[test]
fn does_not_send_reboot_requests_to_radios() {
    let mut host = SimHost::new(SimBoard::new(140));
    let mut radio = PortInfo::new("/dev/ttyUSB0");
    radio.kind = PortKind::TelemetryRadio;
    host.others.push(radio);
    let target = Target::Port("/dev/ttyUSB0".into());
    let e = run(&mut host, &target, &FindOptions::default()).unwrap_err();
    assert!(matches!(e.cause, BootloaderError::NotAnAutopilot { .. }));
    assert_eq!(host.opened_others, 0);
    assert!(
        run(&mut host, &acm(5), &FindOptions::default()).is_err(),
        "missing port"
    );
}

#[test]
fn cancel_while_waiting() {
    let mut host = SimHost::new(SimBoard::new(140));
    host.plug_in_at = std::time::Duration::from_secs(1000);
    let cancel = CancelToken::new();
    let trigger = cancel.clone();
    let mut calls = 0;
    let result = find_bootloader(
        &mut host,
        &Target::NextPlugged,
        &FindOptions::default(),
        &mut |_| {
            calls += 1;
            if calls > 5 {
                trigger.cancel();
            }
        },
        &cancel,
    );
    assert!(matches!(result, Err(BootloaderError::Cancelled)));
}
