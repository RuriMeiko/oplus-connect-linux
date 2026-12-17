//! Standalone GTK4/WebKitGTK helper process for the official OPPO / HeyTap
//! account sign-in dialog. Spawned by the GPUI app (`OPLUS_LOGIN_HELPER=1`) so
//! the main process stays pure GPUI/GPU without a nested GTK event loop.

use crate::account::{self, AccountBrand};
use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;
use webkit6::prelude::*;

pub fn run_login_helper() {
    let app = adw::Application::builder()
        .application_id("org.oplus.ConnectLinux.LoginDialog")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();

    app.connect_activate(|app| {
        adw::StyleManager::default().set_color_scheme(adw::ColorScheme::ForceLight);

        let dialog = adw::Window::builder()
            .application(app)
            .modal(false)
            .title("Đăng nhập bằng tài khoản OPPO")
            .default_width(540)
            .default_height(680)
            .build();

        let vbox = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let header = adw::HeaderBar::new();

        let brand_dd = gtk::DropDown::from_strings(&[
            "OPPO Toàn cầu",
            "OPPO Trung Quốc",
            "OnePlus Toàn cầu",
        ]);
        brand_dd.set_selected(0);
        header.pack_start(&brand_dd);
        vbox.append(&header);

        let status_lbl = gtk::Label::new(Some(
            "Đăng nhập bằng mã QR hoặc mật khẩu để mở khóa các tính năng tài khoản OPPO",
        ));
        status_lbl.add_css_class("dim-label");
        status_lbl.set_margin_top(6);
        status_lbl.set_margin_bottom(6);
        vbox.append(&status_lbl);

        let webview = webkit6::WebView::new();
        webview.set_vexpand(true);
        webview.set_hexpand(true);
        vbox.append(&webview);

        let current_brand = Rc::new(Cell::new(AccountBrand::OppoGlobal));
        let load_brand = {
            let wv = webview.clone();
            let cb = current_brand.clone();
            move |brand: AccountBrand| {
                cb.set(brand);
                if brand == AccountBrand::OppoChina {
                    wv.load_uri(
                        "https://pcassistant-account-cn.oppo.com/html/newIndex.html?lang=en-US",
                    );
                } else {
                    wv.load_html(&brand.login_html(), Some("https://id.heytap.com/"));
                }
            }
        };
        load_brand(AccountBrand::OppoGlobal);

        {
            let lb = load_brand.clone();
            brand_dd.connect_selected_notify(move |dd| {
                let b = match dd.selected() {
                    1 => AccountBrand::OppoChina,
                    2 => AccountBrand::OnePlusGlobal,
                    _ => AccountBrand::OppoGlobal,
                };
                lb(b);
            });
        }

        let handled = Rc::new(Cell::new(false));
        {
            let dlg = dialog.clone();
            let st = status_lbl.clone();
            let cb = current_brand.clone();
            let h = handled.clone();
            let app_c = app.clone();
            webview.connect_uri_notify(move |wv| {
                if h.get() {
                    return;
                }
                if let Some(uri) = wv.uri() {
                    let uri_str = uri.as_str();
                    if uri_str.contains("logonBack.html") {
                        if uri_str.contains("cancel=1") {
                            app_c.quit();
                            return;
                        }
                        if let Some(code) = account::extract_oauth_code(uri_str) {
                            h.set(true);
                            st.set_text("Đang hoàn tất đăng nhập tài khoản OPPO…");
                            let brand = cb.get();
                            let (tx, rx) = std::sync::mpsc::channel();
                            std::thread::spawn(move || {
                                let res = account::complete_oauth_login(brand, &code);
                                let _ = tx.send(res);
                            });
                            let dlg2 = dlg.clone();
                            let st2 = st.clone();
                            let app2 = app_c.clone();
                            glib::timeout_add_local(
                                Duration::from_millis(50),
                                move || match rx.try_recv() {
                                    Ok(Ok(_saved)) => {
                                        let _ = &dlg2;
                                        app2.quit();
                                        glib::ControlFlow::Break
                                    }
                                    Ok(Err(e)) => {
                                        st2.set_text(&format!("Đăng nhập thất bại: {e}"));
                                        glib::ControlFlow::Break
                                    }
                                    Err(std::sync::mpsc::TryRecvError::Empty) => {
                                        glib::ControlFlow::Continue
                                    }
                                    Err(_) => glib::ControlFlow::Break,
                                },
                            );
                        }
                    }
                }
            });
        }

        dialog.set_content(Some(&vbox));
        dialog.present();
    });

    app.run_with_args::<&str>(&[]);
}
