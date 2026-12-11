//! `snapshot` (canvas #14): a board, or one item of it, rendered off screen to a PNG when it is asked for and at no
//! other time, after symbios-overlands `src/agent/daemon/look.rs`.
//!
//! A picture gets a camera of its own, rendering into an image of the picture's size through an egui context of its
//! own. It draws what the board was when the picture was asked for, as the window draws the board in front: the
//! board's heading, the line that says where it comes from, and its items as its layout places them, from the top;
//! or one item alone, across the picture. It draws until every content it shows is ready, is read back once, and
//! goes with its image and all that was made to render it; a few more frames let the GPU's copies go too
//! ([`RELEASE_FRAMES`]), so that between pictures nothing renders or stays but the window's. Its contents are made
//! ready by loaders of its own and kept as textures of its own context, apart from the window's.
//!
//! It is drawn at the window's pixels per point, so that its text is as large as the person sees it, and in the
//! window's theme; at the window's own size when the call names none. It works while the window is covered or
//! minimized: the app still runs its frames when woken (canvas #8), and a picture keeps it woken until it is done.
//!
//! What a picture draws follows from the [`Page`] it is given, not from the live board: the values its controls show
//! as they stood, and later clock positions too (canvas #51). A picture takes no input. Pictures are taken one at a
//! time, in the order they were asked for; one that cannot be read back within [`SNAPSHOT_WITHIN`] of being asked
//! for is refused, as its call stops waiting soon after.
//!
//! A canvas without a renderer (`CANVAS_HEADLESS=1`, for tests) draws nothing, and refuses every snapshot ([`ask`]).
//! One rendering without a window (`CANVAS_HEADLESS=render`, for tests that look at pixels) takes them as the canvas
//! with a window does, at [`FALLBACK_SIZE`] when the call names no size, at 1 pixel per point and in the dark theme:
//! what a window of that size and scale would show, pixel for pixel.

use std::collections::VecDeque;
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use bevy::asset::RenderAssetUsages;
use bevy::camera::{ImageRenderTarget, RenderTarget};
use bevy::ecs::schedule::ScheduleLabel;
use bevy::prelude::*;
use bevy::render::gpu_readback::{ReadbackComplete, ReadbackOnce};
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat, TextureUsages};
use bevy::render::renderer::RenderDevice;
use bevy::render::view::Msaa;
use bevy::window::PrimaryWindow;
use bevy_egui::{EguiContext, EguiManagedTextures, EguiSchedule, PrimaryEguiContext, egui};
use image::{ExtendedColorType, ImageEncoder};
use symbios_canvas_protocol::{
    Answer, Bytes, Call, Code, Failure, HeldItem, Id, MAX_CONTENT_BYTES, Node, Request, Size,
    SnapshotTaken, State,
};

use crate::boards::{Boards, no_such_board};
use crate::control::Waker;
use crate::controls::Controls;
use crate::shown::{Loader, Shown};
use crate::store::Store;
use crate::{tabs, ui};

/// How long after it was asked for a picture must be read back. The socket's thread waits for an answer for
/// `Request::answer_within`, 30 s; this leaves 10 s to write the PNG and send it, and a picture of the largest size
/// takes a few of them to write in a debug build.
pub const SNAPSHOT_WITHIN: Duration = Duration::from_secs(20);

/// How many frames in a row a picture is drawn at its size, with every content it shows ready, before it is read
/// back: a new context lays out its fonts in its first pass, and a layout can take another to settle.
const SETTLED_FRAMES: u32 = 3;

/// How many frames the app runs after a picture went, so that the GPU's copies of what rendered it go too: Bevy lets
/// a render texture go once it has gone unused for 3 frames, a readback buffer after 10, and a removed image at the
/// next frame's extraction. Without them an idle canvas would hold them until something woke it, up to hundreds of
/// MiB after a picture of the largest size.
const RELEASE_FRAMES: u32 = 12;

/// The size of a picture taken while the window reports none, as a minimized window may, or by a canvas that renders
/// without a window.
const FALLBACK_SIZE: Size = Size {
    width: 1280,
    height: 800,
};

/// The hint of a failure that only a bug in the canvas could cause.
const BUG: &str = "this is a bug in the canvas: report it with the command";

/// The schedule a picture's egui context draws in.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct SnapshotPass;

/// Marks the camera a picture is taken with.
#[derive(Component)]
struct SnapshotCamera;

/// Adds snapshots to a canvas that renders: the one with a window, and one rendering without a window for tests. A
/// canvas without a renderer has nothing to take them with: it never adds this, and [`ask`] refuses them.
pub fn plugin(app: &mut App) {
    app.init_resource::<Snapshots>()
        .add_systems(SnapshotPass, draw)
        .add_systems(Last, advance);
}

/// What a picture shows, as it was when the picture was asked for.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    /// The session the board belongs to.
    pub session: Id,
    /// The board.
    pub board: Id,
    /// The board's revision.
    pub revision: u64,
    /// The values of the board's state, which its controls show as they stood.
    pub values: State,
    /// The whole board, or one item of it.
    pub shows: Shows,
}

/// The whole board, or one item of it.
#[derive(Debug, Clone, PartialEq)]
pub enum Shows {
    /// The board, as the window shows it in front.
    Board {
        /// Its title.
        title: String,
        /// Its layout; `None` for the default, one column.
        layout: Option<Node>,
        /// Its items, in the order they were put.
        items: Vec<HeldItem>,
    },
    /// One item alone, across the picture's width.
    Item(HeldItem),
}

/// How the window looks, which a picture follows: its size in pixels, its pixels per point, and its theme.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    size: Size,
    pixels_per_point: f32,
    theme: egui::Theme,
}

impl Look {
    /// The window's look as it is now. A window that reports no size, as a minimized one may, is taken as
    /// [`FALLBACK_SIZE`]; one of a side past [`Size::MAX`] as that side's most. A canvas without a window, which
    /// renders for tests, has no primary egui context either: its look is [`FALLBACK_SIZE`] at 1 pixel per point, in
    /// the dark theme.
    fn of_window(world: &mut World) -> Self {
        let size = world
            .query_filtered::<&Window, With<PrimaryWindow>>()
            .iter(world)
            .next()
            .map_or(FALLBACK_SIZE, |window| {
                fitted(window.physical_width(), window.physical_height())
            });
        let (pixels_per_point, theme) = world
            .query_filtered::<&mut EguiContext, With<PrimaryEguiContext>>()
            .iter_mut(world)
            .next()
            .map_or((1.0, egui::Theme::Dark), |mut context| {
                let ctx = context.get_mut();
                (ctx.pixels_per_point(), ctx.theme())
            });
        Self {
            size,
            pixels_per_point: if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
                pixels_per_point
            } else {
                1.0
            },
            theme,
        }
    }
}

/// A window's size as a picture takes it: [`FALLBACK_SIZE`] when a side is under [`Size::MIN`], and each side at
/// most [`Size::MAX`].
fn fitted(width: u32, height: u32) -> Size {
    if width < Size::MIN || height < Size::MIN {
        return FALLBACK_SIZE;
    }
    Size {
        width: width.min(Size::MAX),
        height: height.min(Size::MAX),
    }
}

/// A picture asked for: what it shows, at which size and in which look, where its answer goes, and when it was asked
/// for.
struct Asked {
    page: Page,
    size: Size,
    look: Look,
    reply: mpsc::Sender<Answer>,
    at: Instant,
}

/// A picture being taken: its camera, the image the camera renders into, the contents it shows as its own context
/// has them and its own loaders make them ready, and how far it has come.
struct Taking {
    asked: Asked,
    camera: Entity,
    target: Handle<Image>,
    shown: Shown,
    loader: Loader,
    stage: Stage,
}

/// How far a picture has come.
enum Stage {
    /// Drawn, so far this many frames in a row at its size with every content it shows ready.
    Drawing { settled: u32 },
    /// Read back: the readback, and its bytes once they land.
    Reading {
        readback: Entity,
        data: Option<Vec<u8>>,
    },
}

/// The pictures asked for: the one being taken, and those waiting their turn, oldest first.
#[derive(Resource, Default)]
pub struct Snapshots {
    taking: Option<Taking>,
    waiting: VecDeque<Asked>,
    /// Frames still to run after the last picture went ([`RELEASE_FRAMES`]).
    release: u32,
}

/// Takes a `snapshot` call. One that cannot be taken is refused on `reply` at once; any other waits its turn, and
/// `reply` gets its picture, or why there is none, once it has been taken.
pub fn ask(world: &mut World, call: &Call, reply: mpsc::Sender<Answer>) {
    match asked(world, call) {
        Ok((page, size, look)) => {
            world.resource_mut::<Snapshots>().waiting.push_back(Asked {
                page,
                size,
                look,
                reply,
                at: Instant::now(),
            });
        }
        Err(failure) => refuse(reply, failure),
    }
}

/// What a `snapshot` call asks for: its page, its size, and the window's look; or why it cannot be taken. The session
/// is checked first, as for every request.
fn asked(world: &mut World, call: &Call) -> Result<(Page, Size, Look), Failure> {
    let Request::Snapshot { board, item, size } = &call.request else {
        return Err(Failure::new(
            Code::Internal,
            format!("`{}` was taken for a snapshot", call.request.command()),
            BUG,
        ));
    };
    let session = call.require_session()?;
    if !world.contains_resource::<Snapshots>() {
        return Err(Failure::new(
            Code::Internal,
            "this canvas runs without a window or a renderer (`CANVAS_HEADLESS=1`, which is for tests) and draws \
             nothing, so it takes no snapshot",
            "take snapshots from a canvas with its window: run `canvas restart` without `CANVAS_HEADLESS` set; a \
             test that looks at pixels starts the canvas with `CANVAS_HEADLESS=render`",
        ));
    }
    if let Some(size) = size {
        size.check()?;
    }
    let found = world
        .resource::<Boards>()
        .find(session, board)
        .ok_or_else(|| no_such_board(board))?;
    let shows = match item {
        Some(item) => Shows::Item(
            found
                .items
                .iter()
                .find(|held| held.id == *item)
                .cloned()
                .ok_or_else(|| no_such_item(board, item))?,
        ),
        None => Shows::Board {
            title: found.title.clone(),
            layout: found.layout.clone(),
            items: found.items.clone(),
        },
    };
    let page = Page {
        session: session.clone(),
        board: board.clone(),
        revision: found.revision,
        values: found.values.clone(),
        shows,
    };
    let look = Look::of_window(world);
    Ok((page, size.unwrap_or(look.size), look))
}

/// The failure for an item the board does not have.
fn no_such_item(board: &Id, item: &Id) -> Failure {
    Failure::new(
        Code::NoSuchItem,
        format!("board `{board}` has no item `{item}`"),
        format!("`canvas board get {board}` lists the board's items"),
    )
}

/// Sends `failure` as the answer on `reply`.
fn refuse(reply: mpsc::Sender<Answer>, failure: Failure) {
    // INTENTIONAL: the client may have stopped waiting; there is nobody left to tell.
    let _ = reply.send(failure.into());
}

/// The failure for a picture that could not be ready in time.
fn too_late() -> Failure {
    Failure::new(
        Code::Internal,
        format!(
            "the snapshot was not ready within {} s of being asked for",
            SNAPSHOT_WITHIN.as_secs()
        ),
        "ask again; if it happens again, the canvas's log says what the app was doing",
    )
}

/// What a picture under way does next.
enum Next {
    Wait,
    Read(Handle<Image>),
    Finish(Vec<u8>),
}

/// Every frame: takes the picture under way a step further, or starts the next one, and keeps the loop woken while
/// any is under way or waiting, and for [`RELEASE_FRAMES`] after the last went. A picture that cannot be read back in
/// time is refused, and goes.
fn advance(world: &mut World) {
    let late = world
        .resource::<Snapshots>()
        .taking
        .as_ref()
        .is_some_and(|taking| taking.asked.at.elapsed() > SNAPSHOT_WITHIN);
    if late && let Some(taking) = world.resource_mut::<Snapshots>().taking.take() {
        clear_away(world, &taking);
        refuse(taking.asked.reply, too_late());
    }
    let next = world
        .resource_mut::<Snapshots>()
        .taking
        .as_mut()
        .map(|taking| match &mut taking.stage {
            Stage::Drawing { settled } if *settled >= SETTLED_FRAMES => {
                Next::Read(taking.target.clone())
            }
            Stage::Drawing { .. } => Next::Wait,
            Stage::Reading { data, .. } => data.take().map_or(Next::Wait, Next::Finish),
        });
    match next {
        None => start_next(world),
        Some(Next::Wait) => {}
        Some(Next::Read(target)) => {
            // Once: by now the image has been rendered into for frames, so the GPU has it to copy.
            let readback = world
                .spawn(ReadbackOnce::texture(target))
                .observe(on_picture)
                .id();
            if let Some(taking) = world.resource_mut::<Snapshots>().taking.as_mut() {
                taking.stage = Stage::Reading {
                    readback,
                    data: None,
                };
            }
        }
        Some(Next::Finish(data)) => {
            if let Some(taking) = world.resource_mut::<Snapshots>().taking.take() {
                clear_away(world, &taking);
                finish(taking.asked, data);
            }
        }
    }
    let wake = {
        let mut snapshots = world.resource_mut::<Snapshots>();
        let busy = snapshots.taking.is_some() || !snapshots.waiting.is_empty();
        let releasing = !busy && snapshots.release > 0;
        if releasing {
            snapshots.release -= 1;
        }
        busy || releasing
    };
    if wake {
        world.resource::<Waker>().wake();
    }
}

/// Starts the next picture waiting, passing over and refusing those that waited too long already.
fn start_next(world: &mut World) {
    while let Some(asked) = world.resource_mut::<Snapshots>().waiting.pop_front() {
        if asked.at.elapsed() > SNAPSHOT_WITHIN {
            refuse(asked.reply, too_late());
            continue;
        }
        if let Some(taking) = start(world, asked) {
            world.resource_mut::<Snapshots>().taking = Some(taking);
            return;
        }
    }
}

/// A picture's camera, rendering into an image of its size at the window's pixels per point, with loaders of its own;
/// `None`, and the call refused, when no loader could start.
fn start(world: &mut World, asked: Asked) -> Option<Taking> {
    let loader = match Loader::start(
        world.resource::<Store>().clone(),
        world.resource::<Waker>().clone(),
    ) {
        Ok(loader) => loader,
        Err(message) => {
            refuse(asked.reply, Failure::new(Code::Internal, message, BUG));
            return None;
        }
    };
    let target = world
        .resource_mut::<Assets<Image>>()
        .add(target_image(asked.size));
    let camera = world
        .spawn((
            Camera2d,
            RenderTarget::Image(ImageRenderTarget {
                handle: target.clone(),
                scale_factor: asked.look.pixels_per_point,
            }),
            // egui draws without multisampling; samples would only cost memory.
            Msaa::Off,
            EguiSchedule::new(SnapshotPass),
            SnapshotCamera,
        ))
        .id();
    Some(Taking {
        asked,
        camera,
        target,
        shown: Shown::default(),
        loader,
        stage: Stage::Drawing { settled: 0 },
    })
}

/// The image a picture's camera renders into, which the GPU can copy out: the colours as the window's are, in sRGB.
/// It starts without contents, as the camera clears it before it is drawn on.
fn target_image(size: Size) -> Image {
    let mut image = Image::new_uninit(
        Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.usage =
        TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC | TextureUsages::TEXTURE_BINDING;
    image
}

/// Draws the picture under way in its own context, from its page, and counts the frames in a row it was drawn at its
/// size with every content it shows ready. The first passes of a new context come before it has the picture's size,
/// and the picture's first scale: drawn in them, a board would ask for contents the picture never shows, and the
/// picture would wait for them. Nothing is drawn until the size is right.
fn draw(
    mut context: Single<&mut EguiContext, With<SnapshotCamera>>,
    mut snapshots: ResMut<Snapshots>,
) {
    let Some(taking) = snapshots.taking.as_mut() else {
        return;
    };
    let ctx = context.get_mut();
    ctx.set_theme(taking.asked.look.theme);
    taking.shown.take_ready(&taking.loader, ctx);
    let viewport = ctx.viewport_rect();
    let size = taking.asked.size;
    let points =
        egui::vec2(size.width as f32, size.height as f32) / taking.asked.look.pixels_per_point;
    if (viewport.size() - points).abs().max_elem() >= 1.0 {
        if let Stage::Drawing { settled } = &mut taking.stage {
            *settled = 0;
        }
        return;
    }
    let mut root = egui::Ui::new(
        ctx.clone(),
        egui::Id::new("snapshot"),
        egui::UiBuilder::new()
            .layer_id(egui::LayerId::background())
            .max_rect(viewport),
    );
    let page = &taking.asked.page;
    egui::CentralPanel::default().show(&mut root, |ui| match &page.shows {
        Shows::Board {
            title,
            layout,
            items,
        } => ui::page(
            ui,
            &ui::Page {
                heading: &tabs::heading(title, &page.board),
                session: &page.session,
                board: &page.board,
                revision: page.revision,
                items,
                layout: layout.as_ref(),
            },
            &mut taking.shown,
            &taking.loader,
            &mut Controls::still(&page.values),
        ),
        Shows::Item(item) => {
            taking.shown.draw(
                ui,
                std::slice::from_ref(item),
                None,
                &taking.loader,
                &mut Controls::still(&page.values),
            );
        }
    });
    let ready = !taking.shown.waiting();
    if let Stage::Drawing { settled } = &mut taking.stage {
        *settled = if ready { *settled + 1 } else { 0 };
    }
}

/// The readback landed: its bytes are the picture, taken over rather than copied, as they can be 64 MiB.
fn on_picture(mut landed: On<ReadbackComplete>, mut snapshots: ResMut<Snapshots>) {
    let landed = landed.event_mut();
    if let Some(Taking {
        stage: Stage::Reading { readback, data },
        ..
    }) = snapshots.taking.as_mut()
        && *readback == landed.entity
        && data.is_none()
    {
        *data = Some(std::mem::take(&mut landed.data));
    }
}

/// The picture's camera, its image and its readback go, and the textures of its context ([`free_textures`]): nothing
/// renders for the picture any more, and the next [`RELEASE_FRAMES`] frames let the GPU's copies go.
fn clear_away(world: &mut World, taking: &Taking) {
    world.despawn(taking.camera);
    if let Stage::Reading { readback, .. } = taking.stage {
        world.despawn(readback);
    }
    free_textures(world, taking.camera);
    world.resource_mut::<Assets<Image>>().remove(&taking.target);
    world.resource_mut::<Snapshots>().release = RELEASE_FRAMES;
}

/// Frees the textures bevy_egui made for the egui context of `camera`: its fonts and the images it showed. bevy_egui
/// keeps them by the camera, and frees one only when a pass of its context lets go of it; a context whose camera is
/// gone has no more passes, so without this each picture would leave its textures behind.
fn free_textures(world: &mut World, camera: Entity) {
    let mut freed = Vec::new();
    if let Some(mut textures) = world.get_resource_mut::<EguiManagedTextures>() {
        textures.retain(|(context, _), texture| {
            let theirs = *context == camera;
            if theirs {
                freed.push(texture.handle.clone());
            }
            !theirs
        });
    }
    let mut images = world.resource_mut::<Assets<Image>>();
    for handle in &freed {
        images.remove(handle);
    }
}

/// The picture is read back: it is written as a PNG and answered off the frame, as a large one takes a while.
fn finish(asked: Asked, data: Vec<u8>) {
    let Asked {
        page,
        size,
        reply,
        at,
        ..
    } = asked;
    let spawned = thread::Builder::new()
        .name("canvas-snapshot".into())
        .spawn(move || {
            let answer = match encode(&data, size) {
                Ok(png) => {
                    info!(
                        "a snapshot of {size} of board `{}` taken in {} ms",
                        page.board,
                        at.elapsed().as_millis()
                    );
                    Answer::done(SnapshotTaken {
                        png: Bytes(png),
                        width: size.width,
                        height: size.height,
                        revision: page.revision,
                    })
                }
                Err(failure) => failure.into(),
            };
            // INTENTIONAL: the client may have stopped waiting; there is nobody left to tell.
            let _ = reply.send(answer);
        });
    if let Err(error) = spawned {
        // The answer's sender went with the thread that could not start, and the call hears that the canvas stopped
        // answering it.
        error!("no thread to write a snapshot on: {error}");
    }
}

/// The PNG of a picture read back at `size`. One whose file would pass [`MAX_CONTENT_BYTES`] is refused, as its
/// answer could not carry it.
fn encode(data: &[u8], size: Size) -> Result<Vec<u8>, Failure> {
    let rgb = rgb_rows(data, size)?;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&rgb, size.width, size.height, ExtendedColorType::Rgb8)
        .map_err(|error| {
            Failure::new(
                Code::Internal,
                format!("the snapshot could not be written as a PNG: {error}"),
                BUG,
            )
        })?;
    if png.len() > MAX_CONTENT_BYTES {
        return Err(Failure::new(
            Code::TooLarge,
            format!(
                "the snapshot's PNG is {} bytes, past the {MAX_CONTENT_BYTES} an answer carries",
                png.len()
            ),
            "ask for a smaller size",
        ));
    }
    Ok(png)
}

/// A picture's pixels as RGB, row by row, read from `data` as the GPU copied the image out: each row of the picture's
/// RGBA pixels padded to [`RenderDevice::align_copy_bytes_per_row`]. A board is opaque throughout, so its alpha is
/// left out.
fn rgb_rows(data: &[u8], size: Size) -> Result<Vec<u8>, Failure> {
    let row = size.width as usize * 4;
    let stride = RenderDevice::align_copy_bytes_per_row(row);
    let expected = stride * size.height as usize;
    if data.len() != expected {
        return Err(Failure::new(
            Code::Internal,
            format!(
                "the snapshot was read back as {} bytes, not the {expected} of a {size} picture",
                data.len()
            ),
            BUG,
        ));
    }
    Ok(data
        .chunks_exact(stride)
        .flat_map(|line| {
            line[..row]
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|&[red, green, blue, _]| [red, green, blue])
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use symbios_canvas_protocol::{Content, HeldContent, Item};

    use super::*;
    use crate::control::tests::TestDir;
    use crate::items;

    fn id(name: &str) -> Id {
        Id::new(name).unwrap()
    }

    #[test]
    fn a_window_too_small_to_say_is_taken_at_the_fallback_size_and_a_huge_one_at_the_most_a_side_may_be()
     {
        assert_eq!(
            fitted(1920, 1080),
            Size {
                width: 1920,
                height: 1080
            }
        );
        assert_eq!(fitted(0, 0), FALLBACK_SIZE);
        assert_eq!(fitted(1920, 15), FALLBACK_SIZE);
        assert_eq!(
            fitted(16, 16),
            Size {
                width: 16,
                height: 16
            }
        );
        assert_eq!(
            fitted(5000, 4097),
            Size {
                width: Size::MAX,
                height: Size::MAX
            }
        );
    }

    #[test]
    fn the_textures_of_a_pictures_context_are_freed_and_those_of_the_window_are_kept() {
        let mut world = World::new();
        world.init_resource::<Assets<Image>>();
        world.init_resource::<EguiManagedTextures>();
        let camera = world.spawn_empty().id();
        let window = world.spawn_empty().id();
        let mut keep = |context: Entity, id: u64| {
            let handle = world.resource_mut::<Assets<Image>>().add(Image::default());
            world.resource_mut::<EguiManagedTextures>().insert(
                (context, id),
                bevy_egui::EguiManagedTexture {
                    handle: handle.clone(),
                    color_image: egui::ColorImage::filled([1, 1], egui::Color32::BLACK),
                },
            );
            handle
        };
        let fonts = keep(camera, 0);
        let image = keep(camera, 1);
        let windows = keep(window, 0);

        free_textures(&mut world, camera);

        let textures = world.resource::<EguiManagedTextures>();
        assert_eq!(textures.keys().copied().collect::<Vec<_>>(), [(window, 0)]);
        let images = world.resource::<Assets<Image>>();
        assert!(!images.contains(&fonts) && !images.contains(&image));
        assert!(images.contains(&windows));
    }

    #[test]
    fn the_loop_runs_a_few_frames_after_a_picture_went_and_then_sleeps() {
        let mut world = World::new();
        let (wake, wakes) = mpsc::channel();
        world.insert_resource(Waker::Headless(wake));
        world.insert_resource(Snapshots {
            release: RELEASE_FRAMES,
            ..Snapshots::default()
        });

        let woken: Vec<usize> = (0..RELEASE_FRAMES + 3)
            .map(|_| {
                advance(&mut world);
                wakes.try_iter().count()
            })
            .collect();

        let expected: Vec<usize> = (0..RELEASE_FRAMES + 3)
            .map(|frame| usize::from(frame < RELEASE_FRAMES))
            .collect();
        assert_eq!(woken, expected);
    }

    #[test]
    fn rows_read_back_padded_come_out_whole_and_without_their_padding_or_alpha() {
        // 3 pixels a row is 12 bytes, padded to the 256 the GPU copies rows in.
        let size = Size {
            width: 3,
            height: 2,
        };
        let stride = RenderDevice::align_copy_bytes_per_row(12);
        assert_eq!(stride, 256);
        let mut data = vec![0xEE; stride * 2];
        for (y, line) in data.chunks_exact_mut(stride).enumerate() {
            for x in 0..3 {
                let value = (y * 3 + x) as u8;
                line[x * 4..x * 4 + 4].copy_from_slice(&[value, value + 10, value + 20, 255]);
            }
        }

        let rgb = rgb_rows(&data, size).unwrap();

        assert_eq!(
            rgb,
            [
                0, 10, 20, 1, 11, 21, 2, 12, 22, //
                3, 13, 23, 4, 14, 24, 5, 15, 25,
            ]
        );
        let failure = rgb_rows(&data[1..], size).unwrap_err();
        assert_eq!(failure.code, Code::Internal);
        assert!(failure.message.contains("3x2"), "{}", failure.message);
    }

    #[test]
    fn a_picture_is_written_as_a_png_that_reads_back_as_it_was_drawn() {
        // 64 pixels a row is 256 bytes: rows the GPU copies with no padding.
        let size = Size {
            width: 64,
            height: 20,
        };
        let data: Vec<u8> = (0..64 * 20)
            .flat_map(|pixel: u32| [(pixel % 251) as u8, (pixel % 7) as u8 * 30, 200, 255])
            .collect();

        let png = encode(&data, size).unwrap();

        let read = image::load_from_memory(&png).unwrap().into_rgb8();
        assert_eq!((read.width(), read.height()), (64, 20));
        assert_eq!(read.get_pixel(5, 0).0, [5, 150, 200]);
        assert_eq!(
            read.get_pixel(63, 19).0,
            [(1279 % 251) as u8, (1279 % 7) as u8 * 30, 200]
        );
    }

    /// A world as the app's has it for a call: boards with one board of session `s1`, holding a text and a note,
    /// and, for a canvas with a window, its snapshots.
    fn world_with_board(dir: &TestDir, window: bool) -> World {
        let mut world = World::new();
        let store = Store::open(&dir.join("store"), u64::MAX).unwrap();
        let disk = crate::persist::Disk::open(&dir.join("boards"), Duration::ZERO).unwrap();
        let mut boards = Boards::open(disk).unwrap();
        let held = |name: &str, text: &str| {
            items::keep(
                &store,
                &Item {
                    id: id(name),
                    title: None,
                    caption: None,
                    content: Content::Text { text: text.into() },
                },
            )
            .unwrap()
        };
        boards
            .apply(
                &id("s1"),
                &id("plan"),
                crate::boards::document(
                    "The plan",
                    vec![held("text", "a text"), held("note", "a note")],
                    None,
                ),
                false,
            )
            .unwrap();
        world.insert_resource(boards);
        world.insert_resource(store);
        if window {
            world.init_resource::<Snapshots>();
        }
        world
    }

    fn call(session: Option<&str>, board: &str, item: Option<&str>, size: Option<Size>) -> Call {
        Call::new(
            session.map(id),
            Request::Snapshot {
                board: id(board),
                item: item.map(id),
                size,
            },
        )
    }

    /// The answer `ask` sent at once, if it sent one.
    fn asked_at_once(world: &mut World, call: &Call) -> Option<Answer> {
        let (reply, answer) = mpsc::channel();
        ask(world, call, reply);
        answer.try_recv().ok()
    }

    fn refusal(answer: Option<Answer>) -> Failure {
        match answer {
            Some(Answer::Failed(failure)) => failure,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_canvas_without_a_window_refuses_a_snapshot_and_says_why_once_the_session_is_known() {
        let dir = TestDir::new("snap-headless");
        let mut world = world_with_board(&dir, false);

        let without_session = refusal(asked_at_once(&mut world, &call(None, "plan", None, None)));
        let headless = refusal(asked_at_once(
            &mut world,
            &call(Some("s1"), "plan", None, None),
        ));

        assert_eq!(without_session.code, Code::SessionRequired);
        assert_eq!(headless.code, Code::Internal);
        assert!(
            headless.message.contains("CANVAS_HEADLESS") && !headless.message.contains("yet"),
            "{}",
            headless.message
        );
        assert!(
            headless.hint.contains("canvas restart"),
            "{}",
            headless.hint
        );
    }

    #[test]
    fn a_snapshot_of_a_board_or_item_that_is_not_there_or_of_a_size_out_of_range_is_refused_at_once()
     {
        let dir = TestDir::new("snap-refused");
        let mut world = world_with_board(&dir, true);

        let other_session = refusal(asked_at_once(
            &mut world,
            &call(Some("s2"), "plan", None, None),
        ));
        let no_board = refusal(asked_at_once(
            &mut world,
            &call(Some("s1"), "gone", None, None),
        ));
        let no_item = refusal(asked_at_once(
            &mut world,
            &call(Some("s1"), "plan", Some("gone"), None),
        ));
        let too_small = refusal(asked_at_once(
            &mut world,
            &call(
                Some("s1"),
                "plan",
                None,
                Some(Size {
                    width: 15,
                    height: 800,
                }),
            ),
        ));

        assert_eq!(other_session.code, Code::NoSuchBoard);
        assert_eq!(no_board.code, Code::NoSuchBoard);
        assert_eq!(no_item.code, Code::NoSuchItem);
        assert!(no_item.message.contains("`gone`"), "{}", no_item.message);
        assert_eq!(too_small.code, Code::BadContent);
        assert!(world.resource::<Snapshots>().waiting.is_empty());
    }

    #[test]
    fn a_snapshot_waits_its_turn_with_the_board_as_it_was_asked_for() {
        let dir = TestDir::new("snap-queued");
        let mut world = world_with_board(&dir, true);
        let size = Size {
            width: 640,
            height: 480,
        };

        let board = asked_at_once(&mut world, &call(Some("s1"), "plan", None, Some(size)));
        let item = asked_at_once(&mut world, &call(Some("s1"), "plan", Some("note"), None));
        // The board changes after the pictures were asked for; they show it as it was.
        world
            .resource_mut::<Boards>()
            .remove_item(&id("s1"), &id("plan"), &id("text"))
            .unwrap();

        assert!(board.is_none() && item.is_none(), "answered once taken");
        let snapshots = world.resource::<Snapshots>();
        let [first, second] = [&snapshots.waiting[0], &snapshots.waiting[1]];
        assert_eq!(first.size, size);
        assert_eq!(first.page.revision, 1);
        let Shows::Board { title, items, .. } = &first.page.shows else {
            panic!("the whole board was asked for");
        };
        assert_eq!(title, "The plan");
        let ids: Vec<&str> = items.iter().map(|held| held.id.as_str()).collect();
        assert_eq!(ids, ["text", "note"]);
        // No window here: the fallback size, at one pixel per point.
        assert_eq!(second.size, FALLBACK_SIZE);
        assert_eq!(second.look.pixels_per_point, 1.0);
        let Shows::Item(note) = &second.page.shows else {
            panic!("one item was asked for");
        };
        assert_eq!(note.id, id("note"));
        assert!(matches!(note.content, HeldContent::Text { .. }));
    }
}
