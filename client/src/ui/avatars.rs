use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use githalo::gravatar::GravatarId;
use gpui::{App, Div, Global, IntoElement, RenderImage, RenderOnce, Window, img, prelude::*, px};

const MAX_ACTIVE: usize = 3;
const MAX_ENTRIES: usize = 512;
const RETRY_AFTER: Duration = Duration::from_secs(300);

#[derive(Default)]
struct Avatars {
    cancel: Arc<AtomicBool>,
    pending: HashSet<GravatarId>,
    entries: HashMap<GravatarId, (Instant, Option<Arc<RenderImage>>)>,
}

impl Global for Avatars {}

pub(super) fn set_enabled(enabled: bool, cx: &mut App) {
    if enabled == cx.has_global::<Avatars>() {
        return;
    }
    if enabled {
        cx.set_global(Avatars::default());
    } else {
        let cache = cx.remove_global::<Avatars>();
        cache.cancel.store(true, Ordering::Release);
        for image in cache.entries.into_values().filter_map(|(_, image)| image) {
            cx.drop_image(image, None);
        }
    }
    cx.refresh_windows();
}

fn lookup(id: GravatarId, cx: &mut App) -> Option<Arc<RenderImage>> {
    let cache = cx.try_global::<Avatars>()?;
    if let Some((created, image)) = cache.entries.get(&id)
        && (image.is_some() || created.elapsed() < RETRY_AFTER)
    {
        return image.clone();
    }
    // Reconsider visible rows on completion instead of queuing scrolled-away authors.
    if cache.pending.len() >= MAX_ACTIVE || cache.pending.contains(&id) {
        return None;
    }
    let cancel = cache.cancel.clone();
    cx.global_mut::<Avatars>().pending.insert(id);
    cx.spawn(async move |cx| {
        let token = cancel.clone();
        let image = cx
            .background_spawn(async move {
                let pixels = id.load(&token)?;
                Some(Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])))
            })
            .await;
        cx.update(|cx| {
            if cancel.load(Ordering::Acquire) {
                return;
            }
            let cache = cx.global_mut::<Avatars>();
            cache.pending.remove(&id);
            cache.entries.insert(id, (Instant::now(), image));
            if cache.entries.len() > MAX_ENTRIES
                && let Some(oldest) = cache
                    .entries
                    .iter()
                    .min_by_key(|(_, (time, _))| *time)
                    .map(|(&key, _)| key)
                && let Some((_, Some(image))) = cache.entries.remove(&oldest)
            {
                cx.drop_image(image, None);
            }
            cx.refresh_windows();
        });
    })
    .detach();
    None
}

#[derive(IntoElement)]
pub(super) struct Avatar {
    pub id: Option<GravatarId>,
    pub size: f32,
    pub fallback: Div,
}

impl RenderOnce for Avatar {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        if let Some(image) = self.id.and_then(|id| lookup(id, cx)) {
            img(image)
                .size(px(self.size))
                .rounded_full()
                .flex_shrink_0()
                .into_any_element()
        } else {
            self.fallback.into_any_element()
        }
    }
}
