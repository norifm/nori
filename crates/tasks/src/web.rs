//! Tasks on a browser's event loop: the thread the module runs on (a page or a worker), timers by
//! `setTimeout`.

use std::cell::Cell;
use std::future::Future;
use std::ops::{Deref, DerefMut};
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use nori_time::Duration;
use wasm_bindgen::prelude::{wasm_bindgen, Closure};
use wasm_bindgen::{JsCast, JsValue};

use crate::{Sleep, Task, Tasks};

#[wasm_bindgen]
extern "C" {
    #[wasm_bindgen(js_name = setTimeout, catch)]
    fn set_timeout(callback: &js_sys::Function, ms: f64) -> Result<JsValue, JsValue>;
    #[wasm_bindgen(js_name = clearTimeout)]
    fn clear_timeout(id: &JsValue);
}

/// The event loop of the thread the module runs on.
pub struct Local;

impl Tasks for Local {
    fn spawn(&self, task: Task) {
        wasm_bindgen_futures::spawn_local(task);
    }

    fn sleep(&self, after: Duration) -> Sleep {
        let state = Rc::new(TimerState::default());
        let fired = state.clone();
        let callback = Closure::<dyn FnMut()>::new(move || {
            fired.elapsed.set(true);
            if let Some(task) = fired.task.take() {
                task.wake();
            }
        });
        let Ok(id) = set_timeout(callback.as_ref().unchecked_ref(), after.as_millis() as f64) else {
            return Box::pin(std::future::ready(()));
        };
        Box::pin(OneThread(Timer { id, state, _callback: callback }))
    }
}

#[derive(Default)]
struct TimerState {
    elapsed: Cell<bool>,
    task: Cell<Option<Waker>>,
}

// Keep the callback with the sleep. A promise whose timeout was cleared would never settle
// and its JsFuture would keep the task's waker.
struct Timer {
    id: JsValue,
    state: Rc<TimerState>,
    _callback: Closure<dyn FnMut()>,
}

impl Future for Timer {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.state.elapsed.get() {
            return Poll::Ready(());
        }
        self.state.task.set(Some(cx.waker().clone()));
        Poll::Pending
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if !self.state.elapsed.get() {
            clear_timeout(&self.id);
        }
    }
}

/// A value holding JS values, which are not `Send`: the module runs on one thread (no wasm threads),
/// so it is never sent or shared anywhere.
#[derive(Clone)]
pub struct OneThread<T>(pub T);

// SAFETY: wasm32-unknown-unknown without atomics has one thread.
unsafe impl<T> Send for OneThread<T> {}
unsafe impl<T> Sync for OneThread<T> {}

impl<T> Deref for OneThread<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T> DerefMut for OneThread<T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.0
    }
}

impl<F: Future> Future for OneThread<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        // SAFETY: the inner future is never moved out of the pinned wrapper.
        unsafe { self.map_unchecked_mut(|s| &mut s.0) }.poll(cx)
    }
}
