//! Trusting a server's new certificate while unlocked. The vault stops syncing
//! when the server presents one this device does not trust; the banner's Review
//! fetches what it presents, and a yes saves it and lets the vault carry on with
//! the same session.

use std::rc::Rc;

use rustls_pki_types::CertificateDer;
use sealbook_client::{certificate_fingerprint, fetch_server_certificate};
use slint::ComponentHandle;

use super::{toast, Shared};
use crate::auth::flows;
use crate::auth::trust::{self, Standing};
use crate::{AppWindow, DialogKind, ShellBridge};

/// The certificate the dialog is asking about.
pub(super) struct Presented {
    server: String,
    cert: CertificateDer<'static>,
    public: bool,
}

fn review(controller: &Shared) {
    let Some(server) = controller
        .borrow()
        .account
        .as_ref()
        .map(|account| account.server.clone())
    else {
        return;
    };
    let probe = flows::run({
        let server = server.clone();
        move || async move { fetch_server_certificate(&server).await }
    });
    let controller = Rc::clone(controller);
    let _ = slint::spawn_local(async move {
        let probed = probe.await;
        let mut this = controller.borrow_mut();
        let presented = match probed {
            Ok(Ok(presented)) => presented,
            Ok(Err(error)) => {
                return toast(
                    &this.ui,
                    &format!("Could not reach {server}: {error}"),
                    true,
                )
            }
            Err(_) => return toast(&this.ui, "Checking the server stopped unexpectedly.", true),
        };
        let was_pinned = this
            .data_root
            .as_deref()
            .is_some_and(|root| matches!(trust::standing(root, &server), Standing::Pinned(_)));
        let print = certificate_fingerprint(&presented.certificate);
        this.with_shell(|shell| {
            shell.set_certificate_server(server.as_str().into());
            shell.set_certificate_fingerprint(print.as_str().into());
            shell.set_certificate_public(presented.publicly_trusted);
            shell.set_certificate_was_pinned(was_pinned);
        });
        this.certificate = Some(Presented {
            server,
            cert: presented.certificate,
            public: presented.publicly_trusted,
        });
        this.open_dialog(DialogKind::Certificate);
    });
}

fn accept(controller: &Shared) {
    let reply = {
        let this = controller.borrow();
        let (Some(vault), Some(root)) = (this.vault.clone(), this.data_root.clone()) else {
            return;
        };
        let Some(presented) = &this.certificate else {
            return;
        };
        let saved = trust::accept(
            &root,
            &presented.server,
            presented.cert.clone(),
            presented.public,
        );
        match saved {
            Ok(pinned) => {
                this.dialog_working();
                vault.trust_certificate(pinned)
            }
            Err(message) => {
                return this.dialog_failed(&format!("Could not save that choice: {message}"));
            }
        }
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
