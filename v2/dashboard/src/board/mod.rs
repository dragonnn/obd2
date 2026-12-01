use std::fs;
use std::process::Command;

#[cfg(feature = "board-kms")]
mod touch;

#[cfg(feature = "board-kms")]
pub fn touch_install() {
    touch::install().unwrap();
}

#[cfg(not(feature = "board-kms"))]
pub fn touch_install() {}

#[cfg(feature = "board-kms")]
pub fn configure_backend() {
    // Keep the board executable self-contained: the LinuxKMS backend must be
    // directed to the legacy framebuffer and use the panel's 90-degree
    // orientation before Slint creates its window/backend.
    unsafe {
        std::env::set_var("SLINT_BACKEND", "linuxkms-software");
        std::env::set_var("SLINT_BACKEND_LINUXFB", "1");
        std::env::set_var("SLINT_KMS_ROTATION", "90");
    }
}

#[cfg(not(feature = "board-kms"))]
pub fn configure_backend() {}

#[cfg(feature = "board-kms")]
pub fn spawn_system_action(name: &str, program: &str, args: &[&str]) {
    match Command::new(program).args(args).spawn() {
        Ok(_) => eprintln!("power menu: requested {name}"),
        Err(error) => eprintln!("power menu: failed to request {name}: {error}"),
    }
}

#[cfg(not(feature = "board-kms"))]
pub fn spawn_system_action(name: &str, _program: &str, _args: &[&str]) {
    eprintln!("power menu: {name} is disabled outside the board-kms build");
}

#[cfg(feature = "board-kms")]
pub const BACKLIGHT_BRIGHTNESS_PATH: &str = "/sys/class/backlight/co6300/brightness";

#[cfg(feature = "board-kms")]
pub fn read_brightness() -> i32 {
    match fs::read_to_string(BACKLIGHT_BRIGHTNESS_PATH) {
        Ok(value) => match value.trim().parse::<i32>() {
            Ok(value) => value.clamp(0, 255),
            Err(error) => {
                eprintln!("settings menu: invalid brightness value: {error}");
                255
            }
        },
        Err(error) => {
            eprintln!("settings menu: failed to read brightness: {error}");
            255
        }
    }
}

#[cfg(not(feature = "board-kms"))]
pub fn read_brightness() -> i32 {
    255
}

#[cfg(feature = "board-kms")]
pub fn write_brightness(value: i32) {
    let value = value.clamp(0, 255);
    if let Err(error) = fs::write(BACKLIGHT_BRIGHTNESS_PATH, value.to_string()) {
        eprintln!("settings menu: failed to write brightness: {error}");
    }
}

#[cfg(not(feature = "board-kms"))]
pub fn write_brightness(value: i32) {
    eprintln!("settings menu: brightness {value} is disabled outside the board-kms build");
}
