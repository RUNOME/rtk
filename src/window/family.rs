//! Connects windows of different programs, so that a dialog stays over the window that asked for it.

use std::sync::{Arc, OnceLock};

use smithay_client_toolkit::{
    dispatch2::Dispatch2,
    reexports::{
        client::{Connection, QueueHandle, globals::GlobalList, protocol::wl_surface::WlSurface},
        protocols::xdg::{
            dialog::v1::client::{xdg_dialog_v1::XdgDialogV1, xdg_wm_dialog_v1::XdgWmDialogV1},
            foreign::zv2::client::{
                zxdg_exported_v2::{self, ZxdgExportedV2},
                zxdg_exporter_v2::ZxdgExporterV2,
                zxdg_imported_v2::ZxdgImportedV2,
                zxdg_importer_v2::ZxdgImporterV2,
            },
        },
    },
    shell::{WaylandSurface, xdg::window::Window},
};

use super::backend::{Backend, Silent};

/// What other programs call a window, once the desktop said it.
pub type SharedName = Arc<OnceLock<String>>;

/// Waits for the name of the window.
struct NameKeeper(SharedName);

impl Dispatch2<ZxdgExportedV2, Backend> for NameKeeper {
    fn event(
        &self,
        _: &mut Backend,
        _: &ZxdgExportedV2,
        event: zxdg_exported_v2::Event,
        _: &Connection,
        _: &QueueHandle<Backend>,
    ) {
        if let zxdg_exported_v2::Event::Handle { handle } = event
            && self.0.set(handle).is_err()
        {
            tracing::warn!("The desktop named the window twice");
        }
    }
}

/// Keeps the connections of a window to others.
#[derive(Default)]
pub(super) struct Family {
    _exported: Option<ZxdgExportedV2>,
    _parent: Option<ZxdgImportedV2>,
    _dialog: Option<XdgDialogV1>,
}

impl Family {
    /// Lets the desktop name the window, so that dialogs of other programs can belong to it.
    pub fn of_main_window(
        globals: &GlobalList,
        queue: &QueueHandle<Backend>,
        surface: &WlSurface,
        name: SharedName,
    ) -> Self {
        let exporter: Option<ZxdgExporterV2> = globals.bind(queue, 1..=1, Silent).ok();
        Self {
            _exported: exporter.map(|exporter| exporter.export_toplevel(surface, queue, NameKeeper(name))),
            ..Self::default()
        }
    }

    /// Makes the window a dialog of another one, whose name can be missing.
    pub fn of_dialog(
        globals: &GlobalList,
        queue: &QueueHandle<Backend>,
        window: &Window,
        parent: Option<String>,
    ) -> Self {
        let importer: Option<ZxdgImporterV2> = globals.bind(queue, 1..=1, Silent).ok();
        let parent = importer.zip(parent).map(|(importer, name)| {
            let imported = importer.import_toplevel(name, queue, Silent);
            imported.set_parent_of(window.wl_surface());
            imported
        });
        let dialogs: Option<XdgWmDialogV1> = globals.bind(queue, 1..=1, Silent).ok();
        let dialog = dialogs.map(|dialogs| {
            let dialog = dialogs.get_xdg_dialog(window.xdg_toplevel(), queue, Silent);
            dialog.set_modal();
            dialog
        });
        Self {
            _parent: parent,
            _dialog: dialog,
            ..Self::default()
        }
    }
}
