/// Master's 250 ms block (runtime.rs), without the parts that wait for settings.
fn idle_loop(hub: &Arc<Hub>, shared: &SharedRef) -> impl FnMut(&mut gpui::App) {
    let (hub, shared, mut seen) = (hub.clone(), shared.clone(), 0);
    move |cx| {
        let arrived = std::mem::take(&mut *hub.bodies_arrived.lock().unwrap());
        fini_app::reader::bodies_arrived(&arrived);
        let g = integration::runtime::mirror_if_changed(&hub, &shared, seen);
        if g != seen {
            seen = g;
            cx.refresh_windows();
        }
    }
}
