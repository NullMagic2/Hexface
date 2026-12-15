//! Module: hexface.tests.hex_desktop_display
//! Purpose: Qualify desktop accessible semantics, density requests and working assets.
//! Created: 2026-12-10
//! Architecture: SDK objects and disposable files exercise application boundaries;
//! separate native tests inspect display input, pixels and final output encoding.
use hexface_core::ui::accessibility::WidgetAccessibility as _;
use hexface::{
    PixelDimensions, ScaleFactor,
    color::RgbProfile,
    hex_desktop::{
        accessibility as access, assets,
        backdrop_loader::Worker,
        file_model::{Cache, Source},
    },
    image::ImagePixels,
    surface::{CpuSurface, RgbaPixel},
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Files(PathBuf);
impl Files {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "hex-desktop-display-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
const SVG:&[u8]=br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="4"><rect width="4" height="4" fill="#80c040"/><rect x="4" width="4" height="4" fill="#204080"/></svg>"##;
#[test]
fn accessible_names_roles_live_selection_and_retirement_use_sdk_objects() {
    let owner =
        hexface::widget_box::WidgetBox::new(hexface::box_layout::BoxOrientation::Vertical, 0);
    let widget = owner.widget();
    access::name(
        &widget,
        "Résumé très long 日本語.txt",
        hexface::accessibility::AccessibleRole::ICON,
    )
    .unwrap();
    assert_eq!(
        access::snapshot(&widget)["name"],
        "Résumé très long 日本語.txt"
    );
    assert_eq!(access::snapshot(&widget)["role"], 25);
    let events = std::rc::Rc::new(std::cell::RefCell::new(vec![]));
    let e = events.clone();
    widget
        .desktop_accessible()
        .unwrap()
        .connect_selected_changed(move |v| e.borrow_mut().push(v.selected));
    for value in [true, true, false] {
        access::selected(&widget, value).unwrap();
        assert_eq!(access::snapshot(&widget)["selected"], value);
    }
    assert_eq!(*events.borrow(), vec![true, false]);
    widget.set_sensitive(false).unwrap();
    assert_eq!(access::snapshot(&widget)["sensitive"], false);
    widget.destroy();
    assert_eq!(access::snapshot(&widget)["defunct"], true);
}
#[test]
fn physical_requests_cover_five_exact_scales_without_changing_logical_intent() {
    for (n, d, expected) in [(1, 1, 33), (5, 4, 42), (3, 2, 50), (7, 4, 58), (2, 1, 66)] {
        assert_eq!(
            assets::physical_edge(33, ScaleFactor::new(n, d).unwrap()).unwrap(),
            expected
        );
    }
    assert!(assets::physical_edge(0, ScaleFactor::default()).is_err());
    assert!(assets::physical_edge(4096, ScaleFactor::new(2, 1).unwrap()).is_err());
}
#[test]
fn vector_rasters_have_current_physical_detail_and_preserve_aspect_and_color() {
    for edge in [32, 40, 48, 56, 64] {
        let image = assets::decode(SVG, Default::default(), Some(edge)).unwrap();
        assert_eq!(
            (image.dimensions().width(), image.dimensions().height()),
            (edge, edge / 2)
        );
        assert_eq!(image.profile(), RgbProfile::Srgb);
        let p = image.surface().pixel(edge / 4, edge / 4).unwrap();
        assert_eq!([p.red, p.green, p.blue, p.alpha], [128, 192, 64, 255]);
    }
    assert!(assets::decode(SVG, Default::default(), Some(4097)).is_err());
    let mut limits = hexface::png::PngDecodeOptions::default();
    limits.max_decoded_bytes = 100;
    assert!(assets::decode(SVG, limits, Some(64)).is_err());
}
#[test]
fn working_srgb_is_not_encoded_twice_and_alpha_is_preserved() {
    let p = Arc::new(ImagePixels::new(
        CpuSurface::new(
            PixelDimensions::new(2, 2).unwrap(),
            RgbaPixel::new(81, 123, 172, 96),
        )
        .unwrap(),
        RgbProfile::Srgb,
    ));
    let once = assets::working(p.clone()).unwrap();
    assert!(Arc::ptr_eq(&p, &once));
    let twice = assets::working(once.clone()).unwrap();
    assert!(Arc::ptr_eq(&once, &twice));
    let bytes = hexface::png::encode_png_rgba(
        p.dimensions(),
        p.surface().pixels(),
        p.profile(),
        Default::default(),
    )
    .unwrap();
    let loaded = assets::decode(bytes.bytes(), Default::default(), Some(64)).unwrap();
    assert_eq!(loaded.surface().pixels(), p.surface().pixels());
    assert_eq!(loaded.dimensions(), p.dimensions());
}
#[test]
fn non_srgb_assets_normalize_once_without_baking_an_output_profile() {
    let p = Arc::new(ImagePixels::new(
        CpuSurface::new(
            PixelDimensions::new(1, 1).unwrap(),
            RgbaPixel::new(128, 128, 128, 71),
        )
        .unwrap(),
        RgbProfile::DisplayP3,
    ));
    let normalized = assets::working(p).unwrap();
    assert_eq!(normalized.profile(), RgbProfile::Srgb);
    let q = normalized.surface().pixel(0, 0).unwrap();
    assert!(q.red.abs_diff(128) <= 1 && q.green.abs_diff(128) <= 1 && q.blue.abs_diff(128) <= 1);
    assert_eq!(q.alpha, 71);
    assert!(Arc::ptr_eq(
        &normalized,
        &assets::working(normalized.clone()).unwrap()
    ));
}
fn complete(worker: &Worker, generation: u64, edge: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(c) = worker.poll() {
            assert_eq!(c.generation, generation);
            assert_eq!(
                c.images[0].result.as_ref().unwrap().dimensions().width(),
                edge
            );
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
}
#[test]
fn vector_results_and_caches_retire_across_density_round_trips() {
    let f = Files::new();
    let path = f.0.join("image.svg");
    std::fs::write(&path, SVG).unwrap();
    let worker = Worker::new();
    for edge in [32, 64, 32] {
        let generation = worker
            .submit_at_edge(vec![path.clone()], Some(edge))
            .unwrap();
        complete(&worker, generation, edge);
    }
    worker.submit_at_edge(vec![path.clone()], Some(64)).unwrap();
    let generation = worker.submit_at_edge(vec![path], Some(40)).unwrap();
    complete(&worker, generation, 40);
}
#[test]
fn file_model_reloads_vector_metadata_when_density_changes_but_source_does_not() {
    let f = Files::new();
    let desktop = f.0.join("Desktop");
    std::fs::create_dir(&desktop).unwrap();
    let svg = f.0.join("asset.svg");
    std::fs::write(&svg, SVG).unwrap();
    std::fs::write(
        desktop.join("Item.desktop"),
        format!(
            "[Desktop Entry]\nType=Application\nName=Item\nExec=true\nIcon={}\n",
            svg.display()
        ),
    )
    .unwrap();
    let mut source = Source::environment(&f.0.join("scales.json"), Some(desktop), false);
    source.home = f.0.clone();
    source.config = f.0.clone();
    source.places = false;
    source.data.clear();
    let mut cache = Cache::default();
    for (epoch, edge) in [(0, 32), (1, 64), (2, 32)] {
        source.raster_edge = edge;
        source.raster_epoch = epoch;
        let scan = cache.scan(&source, || Ok(())).unwrap();
        assert_eq!(scan.items.len(), 1);
        assert_eq!(
            scan.items[0].custom.as_ref().unwrap().dimensions().width(),
            edge
        );
    }
}

#[test]
fn embedded_linear_icc_png_is_imported_to_srgb_once_with_straight_alpha() {
    // Independent identity-TRC D50 RGB fixture: linear 128/255 becomes sRGB ~188.
    let image = assets::decode(
        include_bytes!("fixtures/hex-desktop-linear-icc.png"),
        Default::default(),
        Some(64),
    )
    .unwrap();
    assert_eq!(image.profile(), RgbProfile::Srgb);
    let p = image.surface().pixel(0, 0).unwrap();
    for c in [p.red, p.green, p.blue] {
        assert!(c.abs_diff(188) <= 1, "{p:?}");
    }
    assert_eq!(p.alpha, 96);
    assert!(Arc::ptr_eq(
        &image,
        &assets::working(image.clone()).unwrap()
    ));
}

#[test]
fn wallpaper_vectors_retain_4k_detail_with_a_separate_decoded_byte_budget() {
    let f = Files::new();
    let path = f.0.join("4k.svg");
    std::fs::write(&path, SVG).unwrap();
    let worker = Worker::new();
    let generation = worker.submit_at_edge(vec![path], Some(3840)).unwrap();
    complete(&worker, generation, 3840);
    assert!(
        assets::decode(
            include_bytes!("fixtures/hex-desktop-unsupported-icc.png"),
            Default::default(),
            None
        )
        .is_err()
    );
}
