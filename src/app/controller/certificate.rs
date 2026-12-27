//! Trusting a server's new certificate while unlocked. The vault stops syncing
//! when the server presents one this device does not trust; the banner's Review
//! fetches what it presents, and a yes has the vault save it and carry on with
//! the same session.

use std::rc::Rc;

use rustls_pki_types::CertificateDer;
use sealbook_client::{certificate_fingerprint, fetch_server_certificate};
use slint::ComponentHandle;

use super::{toast, Shared};
use crate::auth::flows;
use crate::{AppWindow, DialogKind, NoticeTone, ShellBridge};

/// The certificate the dialog is asking about.
pub(super) struct Presented {
    cert: CertificateDer<'static>,
    public: bool,
}

fn review(controller: &Shared) {
    let (server, was_pinned) = {
        let this = controller.borrow();
        let (Some(account), Some(vault)) = (&this.account, &this.vault) else {
            return;
        };
        (account.server.clone(), vault.certificate_pinned())
    };
    let probe = flows::run({
        let server = server.clone();
        move || async move { fetch_server_certificate(&server).await }
    });
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let probed = probe.await;
        let was_pinned = was_pinned.await.unwrap_or(false);
        let mut this = controller.borrow_mut();
        let presented = match probed {
            Ok(Ok(presented)) => presented,
            Ok(Err(error)) => {
                return toast(
                    &this.ui,
                    &format!("Could not reach {server}: {error}"),
                    NoticeTone::Error,
                )
            }
            Err(_) => {
                return toast(
                    &this.ui,
                    "Checking the server stopped unexpectedly.",
                    NoticeTone::Error,
                )
            }
        };
        let print = certificate_fingerprint(&presented.certificate);
        this.with_shell(|shell| {
            shell.set_certificate_server(server.as_str().into());
            shell.set_certificate_fingerprint(print.as_str().into());
            shell.set_certificate_public(presented.publicly_trusted);
            shell.set_certificate_was_pinned(was_pinned);
        });
        this.certificate = Some(Presented {
            cert: presented.certificate,
            public: presented.publicly_trusted,
        });
        this.open_dialog(DialogKind::Certificate);
    });
}

fn accept(controller: &Shared) {
    let reply = {
        let this = controller.borrow();
        let (Some(vault), Some(presented)) = (&this.vault, &this.certificate) else {
            return;
        };
        this.dialog_working();
        // A publicly trusted one needs no pin, and pinning its leaf would
        // refuse it again at every renewal.
        vault.trust_certificate((!presented.public).then(|| presented.cert.clone()))
    };
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let result = reply.await;
        let mut this = controller.borrow_mut();
        match result {
            Ok(Ok(())) => {
                this.certificate = None;
                this.with_shell(|shell| shell.set_dialog_busy(false));
                this.close_dialog();
            }
            Ok(Err(error)) => this.dialog_failed(&error.to_string()),
            Err(_) => this.dialog_failed("The vault stopped before it could carry on."),
        }
    });
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let shell = ui.global::<ShellBridge>();
    let shared = Rc::clone(controller);
    shell.on_review_certificate(move || review(&shared));
    let shared = Rc::clone(controller);
    shell.on_accept_certificate(move || accept(&shared));
}
