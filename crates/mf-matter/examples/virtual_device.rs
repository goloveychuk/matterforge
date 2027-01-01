//! A device to try `matterforge fabric` with, without hardware. Any signed update of ours installs, whatever is in it:
//!
//! ```sh
//! cargo run -p mf-matter --example virtual_device
//! ```

#[allow(dead_code)]
#[path = "../tests/device/mod.rs"]
mod device;

fn main() {
    env_logger::init();
    let device = device::Device::start("Virtual lamp");
    println!("in pairing mode for 15 minutes, code {}", device.code);
    println!("Ctrl+C stops it, and it forgets everything");
    loop {
        std::thread::park();
    }
}
