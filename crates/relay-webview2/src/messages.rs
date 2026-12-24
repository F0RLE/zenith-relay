use webview2_com::{
    GetCookiesCompletedHandler,
    Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2_2},
    WebMessageReceivedEventHandler, take_pwstr,
};
use windows_core::{HSTRING, Interface, PWSTR, Result};

/// Receives top-level WebView2 messages, without injecting an IPC object.
pub fn receive_web_messages(
    webview: &ICoreWebView2,
    receive: impl Fn(String, String) + 'static,
) -> Result<()> {
    let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
        if let Some(args) = args {
            // SAFETY: Args and their out parameters are used on the owning UI thread.
            unsafe {
                let mut source = PWSTR::null();
                args.Source(&mut source)?;
                let source = take_pwstr(source);
                let mut message = PWSTR::null();
                args.WebMessageAsJson(&mut message)?;
                receive(source, take_pwstr(message));
            }
        }
        Ok(())
    }));
    // SAFETY: The live WebView retains the handler on its owning UI thread.
    unsafe { webview.add_WebMessageReceived(&handler, &mut 0) }
}

/// Posts serialized JSON to the current top-level document. The caller checks
/// the document's origin on the owning thread before sending.
pub fn post_web_message(webview: &ICoreWebView2, json: &str) -> Result<()> {
    let json = HSTRING::from(json);
    // SAFETY: WebView2 copies the null-terminated string during the call.
    unsafe { webview.PostWebMessageAsJson(&json) }
}

/// Reads one Secure, HttpOnly, host-scoped cookie asynchronously on the
/// native thread. The value must not be returned to the renderer.
pub fn read_host_cookie(
    webview: &ICoreWebView2,
    url: &str,
    name: &'static str,
    receive: impl FnOnce(Option<String>) + 'static,
) -> Result<()> {
    let handler = GetCookiesCompletedHandler::create(Box::new(move |status, list| {
        let value = (|| -> Result<Option<String>> {
            status?;
            let Some(list) = list else { return Ok(None) };
            let mut count = 0;
            let mut found = None;
            // SAFETY: Cookie list and out parameters belong to this callback's UI thread.
            unsafe {
                list.Count(&mut count)?;
                for index in 0..count {
                    let cookie = list.GetValueAtIndex(index)?;
                    let mut raw = PWSTR::null();
                    cookie.Name(&mut raw)?;
                    if take_pwstr(raw) != name {
                        continue;
                    }
                    if found.is_some() {
                        return Ok(None);
                    }
                    let (mut secure, mut http_only) = (false.into(), false.into());
                    cookie.IsSecure(&mut secure)?;
                    cookie.IsHttpOnly(&mut http_only)?;
                    if !secure.as_bool() || !http_only.as_bool() {
                        return Ok(None);
                    }
                    let mut raw = PWSTR::null();
                    cookie.Value(&mut raw)?;
                    found = Some(take_pwstr(raw));
                }
            }
            Ok(found)
        })();
        receive(value.ok().flatten());
        Ok(())
    }));
    // SAFETY: The WebView is invoked on its owning thread and retains the
    // completion handler until it has copied the result.
    unsafe {
        webview
            .cast::<ICoreWebView2_2>()?
            .CookieManager()?
            .GetCookies(&HSTRING::from(url), &handler)
    }
}
