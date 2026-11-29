use std::os::unix::io::OwnedFd;

use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::element::surface::{
    WaylandSurfaceRenderElement, render_elements_from_surface_tree,
};
use smithay::backend::renderer::element::utils::CropRenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::utils::draw_render_elements;
use smithay::backend::renderer::{Bind, Color32F, Frame, Renderer};
use smithay::utils::{Physical, Point, Rectangle, Size, Transform};

use super::{State, popups_over, window_origin};

impl State {
    /// Draw the client pane `id` of tab `tab` of workspace `workspace`
    /// shows, with its popups in front, into `target` at the size of the
    /// pane's client area, and return the fence to wait on.
    pub(super) fn render_pane<T>(
        &mut self,
        target: &mut T,
        workspace: usize,
        tab: usize,
        id: usize,
    ) -> Result<Option<OwnedFd>, String>
    where
        GlesRenderer: Bind<T>,
    {
        let entry = &self.workspaces[workspace].tabs[tab];
        let pane = entry.layout.pane(id).ok_or("the pane has gone")?;
        let size = self.client_area(pane).size;
        let toplevel = entry.toplevel(id).map(|toplevel| toplevel.wl_surface());
        let scale = self.scale;
        let renderer = &mut self.gpu.renderer;
        let crop = Rectangle::from_size(size);
        let mut surfaces: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
        if let Some(toplevel) = toplevel {
            for (popup, at) in popups_over(toplevel) {
                surfaces.extend(render_elements_from_surface_tree(
                    renderer,
                    popup.wl_surface(),
                    at.to_physical_precise_round(scale),
                    scale,
                    1.0,
                    Kind::Unspecified,
                ));
            }

            // the pane shows the window geometry, so the buffer's
            // corner sits up and left of the pane by the margin
            // the client draws its shadow in
            let origin: Point<i32, Physical> =
                window_origin(toplevel).to_physical_precise_round(scale);
            surfaces.extend(render_elements_from_surface_tree(
                renderer,
                toplevel,
                Point::<i32, Physical>::from((-origin.x, -origin.y)),
                scale,
                1.0,
                Kind::Unspecified,
            ));
        }
        let elements: Vec<_> = (surfaces.into_iter())
            .filter_map(|surface| CropRenderElement::from_element(surface, scale, crop))
            .collect();
        let mut framebuffer = renderer.bind(target).map_err(|error| error.to_string())?;
        let mut frame = renderer
            .render(&mut framebuffer, size, Transform::Normal)
            .map_err(|error| error.to_string())?;
        frame
            .clear(Color32F::new(0.0, 0.0, 0.0, 0.0), &[crop])
            .map_err(|error| error.to_string())?;
        draw_render_elements::<GlesRenderer, _, _>(&mut frame, scale, &elements, &[crop])
            .map_err(|error| error.to_string())?;
        let sync = frame.finish().map_err(|error| error.to_string())?;
        Ok(sync.export())
    }

    /// The size in pixels of the client area of pane `id` of tab `tab` of
    /// workspace `workspace`, or `None` when it has no room.
    pub(super) fn pane_size(
        &self,
        workspace: usize,
        tab: usize,
        id: usize,
    ) -> Option<Size<i32, Physical>> {
        let pane = self.workspaces[workspace].tabs.get(tab)?.layout.pane(id)?;
        let size = self.client_area(pane).size;
        (size.w > 0 && size.h > 0).then_some(size)
    }
}
