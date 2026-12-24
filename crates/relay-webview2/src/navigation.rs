use std::{cell::Cell, rc::Rc};
use webview2_com::{
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID,
        COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED,
        COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS, ICoreWebView2,
    },
    NavigationCompletedEventHandler, NavigationStartingEventHandler, take_pwstr,
};
use windows_core::{PWSTR, Result};

pub enum InitialNavigation {
    Loaded,
    CertificateError,
    Failed,
}

/// Observe the requested document and its redirects, not the initial blank page.
/// Leave server certificate handling entirely to WebView2.
pub fn watch_initial_navigation(
    webview: &ICoreWebView2,
    url: String,
    complete: impl FnOnce(InitialNavigation) + 'static,
) -> Result<()> {
    let id = Rc::new(Cell::new(None));
    let started = Rc::clone(&id);
    let start = NavigationStartingEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args.filter(|_| started.get().is_none()) {
            // SAFETY: The args are live on this WebView's UI thread.
            unsafe {
                let mut uri = PWSTR::null();
                args.Uri(&mut uri)?;
                if take_pwstr(uri) == url {
                    let mut id = 0;
                    args.NavigationId(&mut id)?;
                    started.set(Some(id));
                }
            }
        }
        Ok(())
    }));
    let complete = Cell::new(Some(complete));
    let end = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            // SAFETY: The args are live on this WebView's UI thread.
            unsafe {
                let mut finished = 0;
                args.NavigationId(&mut finished)?;
                if id.get() == Some(finished)
                    && let Some(complete) = complete.take()
                {
                    let mut success = Default::default();
                    let mut status = Default::default();
                    let result = if args.IsSuccess(&mut success).is_ok() && success.as_bool() {
                        InitialNavigation::Loaded
                    } else if args.WebErrorStatus(&mut status).is_ok()
                        && matches!(
                            status,
                            COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_COMMON_NAME_IS_INCORRECT
                                | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_EXPIRED
                                | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_IS_INVALID
                                | COREWEBVIEW2_WEB_ERROR_STATUS_CERTIFICATE_REVOKED
                                | COREWEBVIEW2_WEB_ERROR_STATUS_CLIENT_CERTIFICATE_CONTAINS_ERRORS
                        )
                    {
                        InitialNavigation::CertificateError
                    } else {
                        InitialNavigation::Failed
                    };
                    complete(result);
                }
            }
        }
        Ok(())
    }));
    // SAFETY: Called on the controller's owning thread. It retains both handlers.
    unsafe {
        webview.add_NavigationStarting(&start, &mut 0)?;
        webview.add_NavigationCompleted(&end, &mut 0)
    }
}
