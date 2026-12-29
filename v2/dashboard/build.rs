use std::{collections::HashMap, fs, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let library = HashMap::from([
        ("lucide".to_string(), PathBuf::from(lucide_slint::lib())),
        (
            // If you are not going to use Lucide Lab, remove this tuple
            "lucide-lab".to_string(),
            PathBuf::from(lucide_slint::lib_lab()),
        ),
    ]);

    // Both startup frames use the U-Boot BMP. Slint decodes the embedded PNG.
    println!("cargo:rerun-if-env-changed=LYRA_BOOT_LOGO");
    let logo = std::env::var("LYRA_BOOT_LOGO")
        .unwrap_or_else(|_| "../buildroot/device/u-boot/logo-co6300.bmp".into());
    println!("cargo:rerun-if-changed={logo}");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let png = out.join("boot-logo.png");
    // Trim equal black margins on opposite sides. The mark stays centered,
    // and LinuxFB only has to blend the pixels around the letters.
    let mut bitmap = image::open(&logo)?.into_rgb8();
    let (w, h) = bitmap.dimensions();
    let (mut dx, mut dy) = (w / 2, h / 2);
    for (x, y, pixel) in bitmap.enumerate_pixels() {
        if pixel.0 != [0, 0, 0] {
            dx = dx.min(x).min(w - 1 - x);
            dy = dy.min(y).min(h - 1 - y);
        }
    }
    image::imageops::crop(&mut bitmap, dx, dy, w - 2 * dx, h - 2 * dy)
        .to_image()
        .save(&png)?;
    // Slint watches the PNG as a build input. Preserve the BMP timestamp
    // so the generated file doesn't invalidate every incremental build.
    fs::File::open(png)?.set_modified(fs::metadata(logo)?.modified()?)?;

    let config = slint_build::CompilerConfiguration::new()
        .with_include_paths(vec![out])
        .with_library_paths(library);

    slint_build::compile_with_config("ui/app-window.slint", config)?;
    Ok(())
}
