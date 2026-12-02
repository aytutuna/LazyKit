// The calls the apps make, on pictures drawn here and on the SmartDoc frames of testdata/scan/pages. The model test needs
// rust/lazy-scan-model/scripts/fetch.sh to have run; it is skipped without the files unless LAZY_SCAN_REQUIRE_MODEL=1, which CI sets.
use lazy_scan_ffi::{
    CaptureState, ImportAction, ImportReason, LiveScanner, ModelSource, PhotoScan, ScanError,
    ScanFilter, ScanImage, ScanPoint, ScanQuad, Scanner,
};
use std::path::PathBuf;
use std::sync::Arc;

/// A model file read when it is asked for, and how often that was.
struct Bytes(Vec<u8>, std::sync::atomic::AtomicUsize);

impl ModelSource for Bytes {
    fn model(&self) -> Result<Vec<u8>, ScanError> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.0.clone())
    }
}

fn image(width: u32, height: u32, shade: u8) -> ScanImage {
    ScanImage {
        width,
        height,
        pixels: [shade, shade, shade, 255].repeat((width * height) as usize),
    }
}

fn point(x: f64, y: f64) -> ScanPoint {
    ScanPoint { x, y }
}

fn quad(corners: [(f64, f64); 4]) -> ScanQuad {
    ScanQuad {
        top_left: point(corners[0].0, corners[0].1),
        top_right: point(corners[1].0, corners[1].1),
        bottom_right: point(corners[2].0, corners[2].1),
        bottom_left: point(corners[3].0, corners[3].1),
    }
}

#[test]
fn a_photo_with_no_model_gets_the_start_of_the_corner_editor() {
    let found = Scanner::new().find_page(image(400, 300, 120)).unwrap();
    assert!(!found.clear);
    assert_eq!(found.corners.top_left.x, 40.0);
    assert_eq!(found.corners.top_left.y, 30.0);
    assert_eq!(found.corners.bottom_right.x, 360.0);
    assert_eq!(found.corners.bottom_right.y, 270.0);
}

#[test]
fn pixels_that_do_not_match_the_size_are_refused() {
    let mut bad = image(10, 10, 0);
    bad.pixels.pop();
    assert!(matches!(
        Scanner::new().find_page(bad),
        Err(ScanError::Invalid { .. })
    ));
    assert!(Scanner::new().find_page(image(0, 10, 0)).is_err());
}

#[test]
fn a_page_is_cut_along_the_corners() {
    let corners = quad([(40.0, 30.0), (360.0, 30.0), (360.0, 270.0), (40.0, 270.0)]);
    let page = Scanner::new()
        .make_page(
            image(400, 300, 120),
            corners,
            ScanFilter::Original,
            Some("US".into()),
        )
        .unwrap()
        .unwrap();
    assert!(!page.gray);
    assert_eq!(
        page.image.pixels.len() as u32,
        page.image.width * page.image.height * 4
    );
    assert!(page.image.width.abs_diff(320) < 40 && page.image.height.abs_diff(240) < 40);
    assert!((50..=1200).contains(&page.dpi));
}

#[test]
fn corners_that_outline_no_page_cut_nothing() {
    let line = quad([(10.0, 10.0), (200.0, 10.0), (200.0, 10.0), (10.0, 10.0)]);
    let page = Scanner::new()
        .make_page(image(400, 300, 120), line, ScanFilter::Original, None)
        .unwrap();
    assert!(page.is_none());
}

#[test]
fn the_whole_photo_is_a_page_and_a_gray_filter_says_so() {
    let page = Scanner::new()
        .make_whole_page(
            image(120, 160, 120),
            ScanFilter::Grayscale,
            Some("CA".into()),
        )
        .unwrap()
        .unwrap();
    assert!(page.gray);
    assert_eq!((page.image.width, page.image.height), (120, 160));
    assert_eq!(page.corners.bottom_right.x, 120.0);
    let colour = Scanner::new()
        .make_whole_page(image(120, 160, 120), ScanFilter::Original, None)
        .unwrap()
        .unwrap();
    assert!(!colour.gray);
}

#[test]
fn a_model_that_does_not_load_says_so() {
    let source = Arc::new(Bytes(vec![1, 2, 3], Default::default()));
    let scanner = Scanner::with_model(source.clone(), "no-such-library".into(), 0);
    // nothing is read until a photo or frame needs the model, and then once
    assert_eq!(source.1.load(std::sync::atomic::Ordering::SeqCst), 0);
    for _ in 0..2 {
        assert!(matches!(
            scanner.find_page(image(40, 30, 0)),
            Err(ScanError::Model { .. })
        ));
    }
    assert_eq!(source.1.load(std::sync::atomic::Ordering::SeqCst), 1);
    // live frames go on without a page
    let live = LiveScanner::new(scanner);
    let update = live
        .process(frame(64, 48), 64, 48, 256, 0, 0.0)
        .unwrap()
        .unwrap();
    assert_eq!(update.state, CaptureState::NoPage);
}

fn frame(width: u32, height: u32) -> Vec<u8> {
    image(width, height, 100).pixels
}

#[test]
fn live_frames_come_at_the_pace_of_the_tracker_and_an_empty_view_has_no_page() {
    let live = LiveScanner::new(Scanner::new());
    assert!(live.due(1000.0, false).unwrap());
    let first = live
        .process(frame(640, 480), 640, 480, 2560, 90, 1000.0)
        .unwrap()
        .unwrap();
    assert_eq!(first.state, CaptureState::NoPage);
    assert!(first.outline.is_none());
    assert!(!live.due(1033.0, false).unwrap());
    assert!(
        live.process(frame(640, 480), 640, 480, 2560, 90, 1033.0)
            .unwrap()
            .is_none()
    );
    assert!(live.due(1090.0, false).unwrap());
    // a warm phone asks for fewer frames
    assert!(!live.due(1100.0, true).unwrap());
    assert!(live.due(1225.0, true).unwrap());
    live.reset().unwrap();
    live.pause().unwrap();
    live.rearm().unwrap();
    live.mark_captured().unwrap();
}

#[test]
fn a_frame_with_the_blue_byte_first_is_read_the_same_way() {
    let live = LiveScanner::new(Scanner::new());
    let update = live
        .process_bgra(frame(64, 48), 64, 48, 256, 90, 0.0)
        .unwrap()
        .unwrap();
    assert_eq!(update.state, CaptureState::NoPage);
    assert!(
        live.process_bgra(vec![0; 10], 64, 48, 256, 0, 500.0)
            .is_err()
    );
}

#[test]
fn a_frame_that_does_not_add_up_is_refused() {
    let live = LiveScanner::new(Scanner::new());
    assert!(live.process(vec![0; 100], 640, 480, 2560, 0, 0.0).is_err());
}

fn models_dir() -> PathBuf {
    std::env::var_os("LAZY_SCAN_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../lazy-scan-model/models")
        })
}

fn pages_dir() -> PathBuf {
    std::env::var_os("LAZYKIT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .join("testdata/scan/pages")
}

#[test]
fn the_model_finds_every_smartdoc_page_through_the_binding() {
    let library = std::env::var_os("ORT_DYLIB_PATH")
        .map(PathBuf::from)
        .or_else(|| {
            [
                "onnxruntime.dll",
                "libonnxruntime.so",
                "libonnxruntime.dylib",
            ]
            .iter()
            .map(|n| models_dir().join(n))
            .find(|p| p.exists())
        });
    let onnx = std::fs::read(models_dir().join("fastvit_t8_h_e_bifpn_256_fp32.onnx"));
    let (Some(library), Ok(onnx)) = (library, onnx) else {
        assert!(
            std::env::var("LAZY_SCAN_REQUIRE_MODEL").as_deref() != Ok("1"),
            "the model or ONNX Runtime is not fetched"
        );
        eprintln!("the model or ONNX Runtime is not fetched, skipping");
        return;
    };
    let source = Arc::new(Bytes(onnx, Default::default()));
    let scanner = Scanner::with_model(source, library.to_string_lossy().into_owned(), 2);
    scanner.ready().unwrap();
    assert_eq!(scanner.engine().unwrap(), "CPU");
    let list: serde_json::Value =
        serde_json::from_slice(&std::fs::read(pages_dir().join("corners.json")).unwrap()).unwrap();
    let mut clear = 0;
    for entry in list.as_array().unwrap() {
        let file = entry["file"].as_str().unwrap();
        let mut decoder = jpeg_decoder::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(pages_dir().join(file)).unwrap(),
        ));
        let rgb = decoder.decode().unwrap();
        let info = decoder.info().unwrap();
        let pixels: Vec<u8> = rgb
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
        let photo = ScanImage {
            width: info.width as u32,
            height: info.height as u32,
            pixels,
        };
        let found = scanner.find_page(photo).unwrap();
        let diagonal = (info.width as f64).hypot(info.height as f64);
        let got = [
            found.corners.top_left,
            found.corners.top_right,
            found.corners.bottom_right,
            found.corners.bottom_left,
        ];
        let truth = ["topLeft", "topRight", "bottomRight", "bottomLeft"]
            .map(|k| (entry[k][0].as_f64().unwrap(), entry[k][1].as_f64().unwrap()));
        // the corners are named by where they sit in the photo, the truth by the page's own top left
        let worst = (0..4)
            .map(|shift| {
                (0..4)
                    .map(|i| {
                        (got[i].x - truth[(i + shift) % 4].0)
                            .hypot(got[i].y - truth[(i + shift) % 4].1)
                    })
                    .fold(0.0, f64::max)
            })
            .fold(f64::MAX, f64::min);
        assert!(worst / diagonal < 0.04, "{file}: {worst:.1} px");
        clear += usize::from(found.clear);
    }
    assert!(clear > 0, "no page was taken without asking");
}

struct Broken;

impl ModelSource for Broken {
    fn model(&self) -> Result<Vec<u8>, ScanError> {
        Err(ScanError::Model {
            reason: "the asset is gone".into(),
        })
    }
}

#[test]
fn a_source_that_fails_keeps_its_reason_on_every_call() {
    let scanner = Scanner::with_model(Arc::new(Broken), "no-such-library".into(), 0);
    for _ in 0..2 {
        match scanner.find_page(image(40, 30, 0)) {
            Err(ScanError::Model { reason }) => assert!(reason.contains("the asset is gone")),
            other => panic!("{other:?}"),
        }
    }
    assert!(scanner.ready().is_err());
    assert!(Scanner::new().ready().is_err());
}

#[test]
fn a_photo_import_without_a_model_falls_back_to_the_page_search() {
    let photo = PhotoScan::new(Scanner::new(), image(400, 300, 120)).unwrap();
    let plan = photo.plan().unwrap();
    assert!(!plan.by_model);
    assert!(!plan.model_failed);
    assert_eq!(plan.action, ImportAction::Review);
    assert_eq!(plan.reason, ImportReason::NothingFound);
    assert_eq!(plan.corners.top_left.x, 40.0);
    assert!(photo.whole_page(Some("CA".into())).unwrap().is_some());
}

#[test]
fn a_photo_import_cuts_along_the_corners_it_is_given_at_the_scan_sizes() {
    let photo = PhotoScan::new(Scanner::new(), image(400, 300, 120)).unwrap();
    let corners = quad([(20.0, 20.0), (380.0, 20.0), (380.0, 280.0), (20.0, 280.0)]);
    let page = photo.page(corners, None).unwrap().unwrap();
    assert!(!page.gray);
    assert!(page.dpi >= 50);
    assert!(photo.page(quad([(0.0, 0.0); 4]), None).unwrap().is_none());
}
