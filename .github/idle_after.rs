fn idle_loop(hub: &Arc<Hub>, shared: &SharedRef) -> impl FnMut(&mut gpui::App) {
    let mut ui = integration::runtime::UiLoop::new(hub.clone(), shared.clone());
    move |cx| {
        ui.pass(cx, 0);
    }
}
