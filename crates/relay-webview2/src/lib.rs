#![cfg(windows)]

use webview2_com::{
    ContextMenuRequestedEventHandler,
    Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND, ICoreWebView2, ICoreWebView2_11,
        ICoreWebView2ContextMenuRequestedEventArgs, ICoreWebView2Controller,
    },
    take_pwstr,
};
use windows_core::{Interface, PWSTR, Result};

pub fn enable_controller_edit_menu(controller: &ICoreWebView2Controller) -> Result<()> {
    // SAFETY: Called on the controller's UI thread with a live WebView2 controller.
    let webview = unsafe { controller.CoreWebView2()? };
    enable_edit_menu(&webview)
}

/// Enable WebView2's native menu with only built-in text editing commands.
/// The WebView takes ownership of the callback until the controller is closed.
pub fn enable_edit_menu(webview: &ICoreWebView2) -> Result<()> {
    let handler = ContextMenuRequestedEventHandler::create(Box::new(|_, args| {
        if let Some(args) = args {
            restrict_menu(&args)?;
        }
        Ok(())
    }));
    // SAFETY: WebView2 interfaces are apartment-bound. The callback and token
    // stay valid for registration; WebView2 retains its own callback reference.
    unsafe {
        let settings = webview.Settings()?;
        // The main WebView starts with default menus enabled. Fail closed if
        // WebView2 cannot install the filter.
        settings.SetAreDefaultContextMenusEnabled(false)?;
        let menu_view = webview.cast::<ICoreWebView2_11>()?;
        let mut token = 0;
        menu_view.add_ContextMenuRequested(&handler, &mut token)?;
        settings.SetAreDefaultContextMenusEnabled(true)
    }
}

fn restrict_menu(args: &ICoreWebView2ContextMenuRequestedEventArgs) -> Result<()> {
    // SAFETY: WebView2 supplies args on its owning thread for this callback.
    // Out params are initialized and each index is valid for the live collection.
    unsafe {
        // Fail closed if a runtime fails to enumerate or filter the menu.
        args.SetHandled(true)?;
        let items = args.MenuItems()?;
        let mut count = 0;
        items.Count(&mut count)?;
        let mut kept = 0;
        for index in (0..count).rev() {
            let item = items.GetValueAtIndex(index)?;
            let mut kind = Default::default();
            item.Kind(&mut kind)?;
            let mut name = PWSTR::null();
            item.Name(&mut name)?;
            // Name transfers ownership of a COM-allocated string.
            let name = take_pwstr(name);
            if kind == COREWEBVIEW2_CONTEXT_MENU_ITEM_KIND_COMMAND
                && matches!(name.as_str(), "cut" | "copy" | "paste" | "selectAll")
            {
                kept += 1;
            } else {
                items.RemoveValueAtIndex(index)?;
            }
        }
        args.SetHandled(kept == 0)
    }
}
