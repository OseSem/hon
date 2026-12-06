//! An image that's decoded and uploaded once it's drawn, not when it's laid out. iced's own
//! image widget asks for the image's size in layout, which loads every cover in a library
//! grid, on screen or not; this one takes the space it's given and fills it.

use iced::advanced::image::Renderer as ImageRenderer;
use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::Tree;
use iced::advanced::{Widget, mouse};
use iced::widget::image::{self, FilterMethod, Handle};
use iced::{ContentFit, Element, Length, Rectangle, Rotation, Size};

/// `handle`, covering the `width` by `height` it's given, cut off outside rounded corners.
pub fn art(handle: Handle, width: Length, height: Length) -> Art {
    Art {
        handle,
        width,
        height,
        radius: 0.0,
        opacity: 1.0,
    }
}

pub struct Art {
    handle: Handle,
    width: Length,
    height: Length,
    radius: f32,
    opacity: f32,
}

impl Art {
    pub fn radius(mut self, radius: f32) -> Art {
        self.radius = radius;
        self
    }

    pub fn opacity(mut self, opacity: f32) -> Art {
        self.opacity = opacity;
        self
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer> for Art
where
    Renderer: ImageRenderer<Handle = Handle>,
{
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(self.width, self.height, Size::ZERO))
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut Renderer,
        _: &Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        // Asking starts the load; the renderer draws again once it's in.
        if renderer.measure_image(&self.handle).is_none() {
            return;
        }
        image::draw(
            renderer,
            layout,
            &self.handle,
            None,
            self.radius.into(),
            ContentFit::Cover,
            FilterMethod::Linear,
            Rotation::default(),
            self.opacity,
            1.0,
        );
    }
}

impl<'a, Message, Theme, Renderer> From<Art> for Element<'a, Message, Theme, Renderer>
where
    Renderer: ImageRenderer<Handle = Handle>,
{
    fn from(art: Art) -> Self {
        Element::new(art)
    }
}
