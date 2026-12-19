//! The contact network map's half of the controller: which graph it shows, the
//! timer that steps the layout while it moves, and the pointer on it.

use slint::ComponentHandle;

use super::{with_controller, Controller, Shared, Source};
use crate::contacts::model::{self, View};
use crate::contacts::network::{self, Graph, Simulation, DEFAULT_VIEW, MAX_ZOOM, MIN_ZOOM};
use crate::{AppWindow, ContactsBridge};

/// Pixels the pointer may wander before a press on an avatar counts as a drag.
const DRAG_THRESHOLD: f64 = 3.0;
/// How far one wheel pixel zooms, as the web's `Math.exp(-pixels * 0.0015)`.
const WHEEL_ZOOM: f64 = 0.0015;

struct Drag {
    id: String,
    start: (f64, f64),
    moved: bool,
}

#[derive(Default)]
pub struct NetworkState {
    every: bool,
    graph: Option<Graph>,
    sim: Option<Simulation>,
    size: Option<(f64, f64)>,
    /// The pan and zoom the person chose; until then the map is kept fitted to the pane.
    view: Option<network::View>,
    hovered: Option<String>,
    drag: Option<Drag>,
    pan: Option<((f64, f64), network::View)>,
    /// The theme the avatars were last drawn for.
    drawn_dark: Option<bool>,
    timer: slint::Timer,
}

impl NetworkState {
    fn view(&self) -> network::View {
        self.view
            .or_else(|| self.sim.as_ref().map(Simulation::fit))
            .unwrap_or(DEFAULT_VIEW)
    }
}

impl Controller {
    /// Shown in the detail pane in detailed mode while no card is open, as on the web.
    fn network_shown(&self) -> bool {
        self.state.detailed
            && self.state.selected.is_none()
            && self.editing.is_none()
            && self.state.view != View::Trash
    }

    /// Rebuilds the map's graph from the cards. An unchanged graph leaves the
    /// layout as it is; a changed one keeps every surviving contact's place.
    pub(super) fn refresh_network(&mut self) {
        let shown = self.network_shown();
        let Some(ui) = self.ui.upgrade() else { return };
        ui.global::<ContactsBridge>().set_network_shown(shown);
        if !shown {
            self.network.timer.stop();
            self.network.hovered = None;
            self.network.drag = None;
            self.network.pan = None;
            return;
        }
        let graph = {
            let (contacts, books): (Vec<_>, Vec<_>) = match &self.source {
                Source::Demo(data) => (data.contacts.iter().collect(), data.books.iter().collect()),
                Source::Live(model) => {
                    (model.contacts().collect(), model.address_books().collect())
                }
            };
            let cards = model::network_cards(&contacts, &books, &self.state);
            network::build(&cards, self.network.every)
        };
        let changed = self.network.graph.as_ref() != Some(&graph);
        if changed || self.network.drawn_dark != Some(self.dark) {
            self.contacts
                .show_network_graph(&ui, &graph, self.network.every, self.dark);
            self.network.drawn_dark = Some(self.dark);
        } else {
            self.contacts.show_network_photos(&graph, self.dark);
        }
        if changed {
            match (&mut self.network.sim, self.network.size) {
                (Some(sim), _) => sim.adopt(&graph),
                (None, Some((width, height))) => {
                    self.network.sim = Some(Simulation::arranged(&graph, width, height));
                }
                (None, None) => {}
            }
            self.network.graph = Some(graph);
        }
        self.paint_network();
        self.wake_network();
    }

    fn paint_network(&self) {
        let (Some(ui), Some(graph), Some(sim)) =
            (self.ui.upgrade(), &self.network.graph, &self.network.sim)
        else {
            return;
        };
        let view = self.network.view();
        let frame = network::frame(graph, sim, view, self.network.hovered.as_deref());
        self.contacts.show_network_frame(&frame);
        let bridge = ui.global::<ContactsBridge>();
        bridge.set_network_can_zoom_in(view.scale < MAX_ZOOM);
        bridge.set_network_can_zoom_out(view.scale > MIN_ZOOM);
        bridge.set_network_can_reset(self.network.view.is_some());
    }

    /// Steps and repaints on a timer while the layout moves or an avatar is
    /// held, then stops, so a map at rest costs nothing.
    fn wake_network(&self) {
        let warm = self.network.sim.as_ref().is_some_and(Simulation::warm);
        if !(warm || self.network.drag.is_some()) || self.network.timer.running() {
            return;
        }
        self.network.timer.start(
            slint::TimerMode::Repeated,
            std::time::Duration::from_millis(16),
            || with_controller(|controller| controller.network_tick()),
        );
    }

    fn network_tick(&mut self) {
        let moving = self.network.sim.as_mut().is_some_and(Simulation::step);
        self.paint_network();
        if !moving && self.network.drag.is_none() {
            self.network.timer.stop();
        }
    }

    fn network_resized(&mut self, width: f64, height: f64) {
        if width < 1.0 || height < 1.0 || self.network.size == Some((width, height)) {
            return;
        }
        self.network.size = Some((width, height));
        match (&mut self.network.sim, &self.network.graph) {
            (Some(sim), _) => sim.resize(width, height),
            (None, Some(graph)) => {
                self.network.sim = Some(Simulation::arranged(graph, width, height));
            }
            (None, None) => {}
        }
        self.paint_network();
        self.wake_network();
    }

    fn network_node_down(&mut self, id: String, x: f64, y: f64) {
        self.network.drag = Some(Drag {
            id,
            start: (x, y),
            moved: false,
        });
    }

    fn network_pan_start(&mut self, x: f64, y: f64) {
        self.network.pan = Some(((x, y), self.network.view()));
    }

    /// The held avatar follows the pointer, pinned so its links pull its
    /// cluster along; with no avatar held, the background pans.
    fn network_move(&mut self, x: f64, y: f64) {
        let view = self.network.view();
        if let Some(drag) = &mut self.network.drag {
            let (dx, dy) = (x - drag.start.0, y - drag.start.1);
            if !drag.moved && dx.hypot(dy) < DRAG_THRESHOLD {
                return;
            }
            drag.moved = true;
            // Held still, or refitting would slide the map under the pointer.
            self.network.view = Some(view);
            let (lx, ly) = view.to_layout(x, y);
            let id = drag.id.clone();
            if let Some(sim) = &mut self.network.sim {
                sim.pin(&id, lx, ly);
            }
            self.paint_network();
            self.wake_network();
        } else if let Some(((sx, sy), start)) = self.network.pan {
            self.network.view = Some(network::View {
                x: start.x + (x - sx),
                y: start.y + (y - sy),
                ..start
            });
            self.paint_network();
        }
    }

    /// Letting go: a drag lets the avatar settle, a press that never moved opens the card.
    fn network_up(&mut self) {
        self.network.pan = None;
        let Some(drag) = self.network.drag.take() else {
            return;
        };
        if drag.moved {
            if let Some(sim) = &mut self.network.sim {
                sim.unpin(&drag.id);
            }
            self.wake_network();
        } else {
            self.select_contact(&drag.id);
        }
    }

    fn network_hover(&mut self, id: String, on: bool) {
        if on {
            self.network.hovered = Some(id);
        } else if self.network.hovered.as_deref() == Some(id.as_str()) {
            self.network.hovered = None;
        } else {
            return;
        }
        self.paint_network();
    }

    fn network_zoom_about(&mut self, factor: f64, x: f64, y: f64) {
        self.network.view = Some(self.network.view().zoom_about(factor, x, y));
        self.paint_network();
    }

    fn network_zoom(&mut self, factor: f64) {
        let (width, height) = self.network.size.unwrap_or_default();
        self.network_zoom_about(factor, width / 2.0, height / 2.0);
    }

    fn network_reset(&mut self) {
        self.network.view = None;
        self.paint_network();
    }

    fn network_every_contact(&mut self, every: bool) {
        if self.network.every != every {
            self.network.every = every;
            self.refresh_network();
        }
    }
}

pub(super) fn wire(ui: &AppWindow, controller: &Shared) {
    let bridge = ui.global::<ContactsBridge>();
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_resized(move |width, height| {
        shared
            .borrow_mut()
            .network_resized(width as f64, height as f64);
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_node_down(move |id, x, y| {
        shared
            .borrow_mut()
            .network_node_down(id.into(), x as f64, y as f64);
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_pan_start(move |x, y| {
        shared.borrow_mut().network_pan_start(x as f64, y as f64);
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_move(move |x, y| shared.borrow_mut().network_move(x as f64, y as f64));
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_up(move || shared.borrow_mut().network_up());
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_hover(move |id, on| shared.borrow_mut().network_hover(id.into(), on));
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_wheel(move |delta, x, y| {
        // Slint reports a wheel turned towards the person as a negative delta,
        // which zooms out, as scrolling down does on the web.
        let factor = (delta as f64 * WHEEL_ZOOM).exp();
        shared
            .borrow_mut()
            .network_zoom_about(factor, x as f64, y as f64);
    });
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_zoom(move |factor| shared.borrow_mut().network_zoom(factor as f64));
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_reset(move || shared.borrow_mut().network_reset());
    let shared = std::rc::Rc::clone(controller);
    bridge.on_network_every_contact(move |every| {
        shared.borrow_mut().network_every_contact(every);
    });
}
