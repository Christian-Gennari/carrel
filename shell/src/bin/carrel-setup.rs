//! `carrel-setup`: the installer's and recovery's screens (see `setup`).

use gtk::prelude::*;

fn main() -> gtk::glib::ExitCode {
    let application = gtk::Application::builder()
        .application_id("page.nostos.Carrel.Setup")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    application.connect_activate(carrel_shell::setup::run);
    application.run()
}
