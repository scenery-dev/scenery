//! Sets this user's Scenery change event once, as the daemon does when
//! something the tray shows changed. For the tray's hand check 9; run it
//! as the same user as the tray.

#[cfg(windows)]
fn main() {
    match scenery_ipc::change_event::ChangeEvent::create().and_then(|event| event.set()) {
        Ok(()) => println!(
            "set {}",
            scenery_ipc::change_event::name().unwrap_or_default()
        ),
        Err(e) => {
            eprintln!("could not set the change event: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("set-change-event runs on Windows only");
    std::process::exit(2);
}
