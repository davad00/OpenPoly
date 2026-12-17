# Drag-out and folder management

## Drag-out

Pressing the left button on an asset card and moving 6 px starts a Windows
OLE drag (`openpoly_fileops::drag::drag_files_with_image`). The data object
comes from `SHCreateDataObject` (CF_HDROP and shell ID list) and carries the
asset's files; copy and link are offered, never move. The card's cached
thumbnail, scaled to at most 128 px, is attached as the drag image through
the shell's `IDragSourceHelper::InitializeFromBitmap`. If that fails, the
shell's default image is shown.

What the original drags (from its compiled QML): `AssetDragArea` snapshots
the card with `grabToImage` and drags one `text/uri-list` entry with
`Qt.CopyAction`. The entry is a `.polydex` quick-import file written by
`dccClients.createQuickImportFile(assetId, type, name)`, which its DCC addons
resolve. When a DCC still needs its addon, the addon zip is dragged instead.
OpenPoly drags the asset's real files, which Explorer and DCCs without
the Polydex addon accept directly. The `.polydex` quick-import format is not
reimplemented, because no OpenPoly DCC addon reads it.

## Folder management

The original's folder menu (`FolderContextMenu`): Refresh Folder, Copy Path,
Reveal in Explorer, Remove from Polydex, Cut, Copy, Paste, Rename, Delete.
OpenPoly has all of these plus "New folder". Cut/Copy + Paste move or copy
folders and asset files between any folders and libraries
(`copy_tree`/`move_tree`, refusing a copy into itself, ` (n)` on clashes).
