//! The PC output: libmpv draws into the window's framebuffer, under the Slint items.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use fliks_screen::mpv::{Mpv, Render, Surface};
use slint::{ComponentHandle, GraphicsAPI, RenderingState};

use crate::AppWindow;

pub fn attach(window: &AppWindow, mpv: Rc<Mpv>) -> Result<Rc<Surface>, String> {
    let surface = Rc::new(Surface::default());
    let (shared, weak) = (surface.clone(), window.as_weak());
    let render = RefCell::new(None::<Render>);
    let notifier = move |state: RenderingState, api: &GraphicsAPI| match state {
        RenderingState::RenderingSetup => {
            let GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
            let (window, queued) = (weak.clone(), Arc::new(AtomicBool::new(false)));
            // Called from mpv's threads: only asks the event loop for a frame.
            let update = move || {
                if !queued.swap(true, Ordering::SeqCst) {
                    let queued = queued.clone();
                    let _ = window.upgrade_in_event_loop(move |window| {
                        queued.store(false, Ordering::SeqCst);
                        window.window().request_redraw();
                    });
                }
            };
            match Render::new(mpv.clone(), *get_proc_address, update) {
                Ok(created) => *render.borrow_mut() = Some(created),
                Err(e) => eprintln!("{e}"),
            }
        }
        RenderingState::BeforeRendering => {
            shared.frame_start();
            if let (Some(render), Some(window)) = (&*render.borrow(), weak.upgrade())
                && shared.active.get()
            {
                let size = window.window().size();
                render.draw((size.width, size.height));
            }
        }
        RenderingState::AfterRendering => {
            shared.frame_end();
            if let Some(render) = &*render.borrow()
                && shared.active.get()
            {
                render.report_swap();
            }
        }
        RenderingState::RenderingTeardown => *render.borrow_mut() = None,
        _ => {}
    };
    window.window().set_rendering_notifier(notifier).map_err(|e| format!("rendering notifier: {e}"))?;
    Ok(surface)
}
