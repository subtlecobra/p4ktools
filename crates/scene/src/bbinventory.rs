//! The game's inventory screen (`Inventory_Main`) as data, showing the containers it is given: the player's own on the left, one that
//! is not theirs on the right.
//!
//! CONFIRMED on the records: the screen places a panel (`Inventory_Panel`) on each side, under the namespaces
//! `inventoryGrid/playerSection` and `inventoryGrid/externalSection`; the panel lists its items by the variable
//! `containers/[0000]/listOfItems`, each with the variables of its tile, and its containers by `inventoryTabsMenu/tabs`; the list is
//! a grid pack; an item's class gives the cells its tile covers (`inventoryOccupancyFixedGridDimensionsUIV4`); a cell is
//! `sv_itemsDimension` wide with `sv_itemsPadding` between two.  The equipment slots are `canvas_Slot_*` widgets, each with its
//! place around the character, the picture it shows when empty and the namespace it reads (`looting/playerEquipment/...`, its `id`
//! 65535 when nothing is worn there).
//!
//! INFERRED, since game code does it: the panel fills the side the screen gives it, the number of cells across, the order the tiles
//! pack in, the texts of the header and of the capacity, and that the preview of a tile is its item seen whole.  The character in the
//! middle is not part of the canvas (the page draws it over this).  Which port of a person each row of the equipment panel
//! and each list of small slots shows is told by the caller.  The details panel, the weight bar and the control hints are left
//! out.
//!
//! A tile is told in the widget it is drawn by (`item`: `[side, index]`), a container tab too (`tab`), a filled slot by `worn`
//! (the index of the thing among those given), and the widgets whose picture is to show one of them have that in `picture`
//! and a placeholder `image`: the page draws it.

use crate::bbcanvas::TextOf;
use crate::bbflat::{doc_json, flatten, palette, Ctx, Var};
use crate::bbmfd::{attach_def, components_of};
use p4k_formats::dcb::{Dcb, Value};
use serde_json::{json, Value as Json};
use std::collections::HashMap;

const SCREEN_CANVAS: &str = "BuildingBlocks_Canvas.Inventory_Main";
/// The brand style of the screen's own canvas.
const BRAND: &str = "S_Inventory";
const STYLE_PREFIX: &str = "BuildingBlocks_Style.";
const SCREEN_SIZE: [f64; 2] = [1920.0, 1080.0];
/// The namespaces of the two sides.
const SIDES: [&str; 2] = ["inventorygrid/playersection", "inventorygrid/externalsection"];
/// The static variables of the screen's canvas that size a cell.
const CELL: &str = "sv_itemsDimension";
const GAP: &str = "sv_itemsPadding";
const CELL_PX: f64 = 89.0;
const GAP_PX: f64 = 2.0;
/// The cells across a panel. INFERRED: as many as fit its 510 canvas units beside the sub tabs and the scroll bar.
const CELLS_ACROSS: u32 = 5;
/// The most tiles and tabs of a side.
const MAX_TILES: usize = 128;
const MAX_TABS: usize = 16;
const GRID_DIMENSIONS: &str = "inventoryOccupancyFixedGridDimensionsUIV4";
/// Widgets of the screen that only game code fills, left out.
const LEFT_OUT: [&str; 5] = ["canvas_SubTabs", "canvas_Paperdoll", "base_DetailsPanel_Container", "base_ControlHints", "Hover Item Tooltip"];
/// Also left out: white surfaces that a material of the game shades, which is not drawn, and a magenta one the records keep for
/// reference.
const SURFACES: [&str; 5] = ["REF___Magenta", "base_PrimitiveBG_ZDepthHack", "base_LeftPanelFrame", "base_RightPanelFrame", "shape_Background_Stroke"];
/// Also left out: the buttons of the screen itself, which do nothing here.
const BUTTONS: [&str; 7] = ["base_Navigation", "button_MoveAll", "button_LootGround", "button_SelectAll", "canvas_Search", "canvas_Filters", "button_Collapse"];
const PANELS: [&str; 2] = ["canvas_LeftPanel", "canvas_RightPanel"];
/// The capacity line, which takes the row the buttons beside it leave free.
const CAPACITY_LINE: &str = "canvas_Capacity";
const ITEM_LIST: &str = "list_CategoryItemList";
const ITEM_ROOT: &str = "base_Panel_ListItem";
const TAB_LIST: &str = "list_Tabs";
const TAB_ICON: &str = "icon_Icon";
const PREVIEW: &str = "ItemModel";
const HEADER_TEXT: &str = "textfield_HeaderText";
/// The text widgets of the capacity line, in the order of [`Panel::capacity_texts`].
const CAPACITY_TEXTS: [&str; 4] = ["Occupancy", "Capacity", "Percent", "SCU"];
/// The two flexible parts of a header, on each side of its text.
const HEADER_SIDES: [&str; 2] = ["base_GreebleLeft_Container", "base_GreebleRight_Container"];
/// Each equipment slot of the screen: its widget, the namespace it reads, and the slot of the person it shows.
const SLOTS: [(&str, &str, &str); 15] = [
    ("canvas_Slot_Helmet", "armourgroup/helmetarmour", "helmet"),
    ("canvas_Slot_ClothingHead", "clothinggroup/clothinghead", "hat"),
    ("canvas_Slot_Glasses-Armor", "clothinggroup/clothingeyes", "eyewear"),
    ("canvas_Slot_Glasses-Clothing", "clothinggroup/clothingeyes", "eyewear"),
    ("canvas_Slot_Coat", "clothinggroup/clothingtorsosecondary", "jacket"),
    ("canvas_Slot_CoreArmor", "armourgroup/corearmour", "core"),
    ("canvas_Slot_ClothingTorsoPrimary", "clothinggroup/clothingtorsoprimary", "shirt"),
    ("canvas_Slot_Undersuit-Armor", "undersuit", "undersuit"),
    ("canvas_Slot_Undersuit-Clothing", "undersuit", "undersuit"),
    ("canvas_Slot_ArmsArmor", "armourgroup/armsarmour", "arms"),
    ("canvas_Slot_ClothingHands", "clothinggroup/clothinghands", "gloves"),
    ("canvas_Slot_LegArmor", "armourgroup/legsarmour", "legs"),
    ("canvas_Slot_ClothingLegs", "clothinggroup/clothinglegs", "trousers"),
    ("canvas_Slot_ClothingFeet", "clothinggroup/clothingfeet", "shoes"),
    ("canvas_Slot_Backpack", "storagegroup/storagebackpack", "backpack"),
];
/// The lists of small slots: the namespace of each, the group whose number of ports sizes it, and the slot its things are
/// given under.
const LISTS: [(&str, &str, &str, &str); 3] = [
    ("canvas_SlotList_Throwables", "lootthrowablesgroup", "throwablesgroup", "throwable"),
    ("canvas_SlotList_Attachments", "lootattachmentsgroup", "attachmentsgroup", "attachment"),
    ("canvas_SlotList_Consumables", "lootconsumablegroup", "consumablegroup", "consumable"),
];
const LIST_LENGTHS: &str = "inventorygrid/pitinventorygrid/dragequipment";
/// The widget of a list of small slots, and how far right of its anchor the screen places each of the three.  CONFIRMED on the
/// records; the number goes to the list in the same slot as its length, so the flattened list does not keep it.  INFERRED: the
/// anchor, which the game puts on the port on the character, is left in the middle.
const SLOT_LIST: &str = "list_SlotList";
const SLOT_LIST_X: f64 = -268.0;
/// The rows of the equipment panel above the player's side, on its weapon and utility tabs: the widgets of each, the namespace
/// it reads and the slot it shows.
const ROWS: [(&[&str], &str, &str); 7] = [
    (&["canvas_Weapons_Primary"], "primaryweapongroup", "primary"),
    (&["canvas_Weapons_Secondary"], "secondaryweapongroup", "secondary"),
    (&["canvas_Weapons_SideArm"], "sidearmweapongroup", "sidearm"),
    (&["canvas_Weapons_Handheld", "canvas_Utility_Handheld"], "heldweapongroup", "held"),
    (&["canvas_Utility_Gadget"], "gadgetgroup", "gadget"),
    (&["canvas_Utility_MeleeWeapon"], "meleeweapon", "melee"),
    (&["canvas_Utility_MiningGadget"], "mininggadgetgroup", "mining"),
];
/// The entry a list of small slots copies, the thing of a row and each thing attached to it.
const LIST_ENTRY: &str = "canvas_Item";
const ROW_THING: &str = "canvas_MainSlot";
const ROW_ATTACHMENT: &str = "canvas_Attachment";
/// The variable that says the utility tab of the equipment panel is chosen, not the weapons one.
const UTILITY_TAB: &str = "uv_inventory_equipment_selectedtab";
/// A thing attached to what a row holds is given under the row's slot with this after it.
pub const ATTACHED: &str = "+";
const EXPANDED: &str = "uv_inventory_equipment_isexpanded";
const EQUIPMENT: &str = "looting/playerequipment";
/// The widget of a slot that shows what is in it.
const SLOT_WINDOW: &str = "canvas_Slot";
/// The `id` of a slot with nothing in it, as the screen's bindings test it.
const NOTHING: f64 = 65535.0;
/// The placeholder of a picture the page draws.
pub const PICTURE: &str = "inventory:picture";

/// One tile: a thing, or several identical ones.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    pub class: String,
    pub count: usize,
    /// Whether it holds things itself.
    pub container: bool,
}

/// One side of the screen: a container and what is listed in it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    /// The name of the shown container, English and Spanish.
    pub title: [String; 2],
    /// The containers that can be chosen on this side, and which is shown.
    pub tabs: usize,
    pub selected: usize,
    pub tiles: Vec<Tile>,
    /// The room the listed things take and the room there is, in millionths of an SCU.
    pub used: u64,
    pub capacity: Option<u64>,
}

impl Panel {
    /// Used, capacity and percent as the capacity line writes them; a part not known is empty.
    fn capacity_texts(&self) -> [String; 4] {
        let unit = |n: u64| format!("{n} µSCU");
        // the unit is in the texts, so the widget for it stays empty; the bar tells the share, which written out would not fit
        [unit(self.used), self.capacity.map_or_else(String::new, |c| format!("/ {}", unit(c))), String::new(), String::new()]
    }
}

/// The cells a class covers in the grid, across and down (one of each when its record says nothing).
pub fn cells_of(d: &Dcb, class: &str) -> [u32; 2] {
    let components = components_of(d, class).unwrap_or_default();
    let grid = attach_def(&components).and_then(|a| a.get(GRID_DIMENSIONS));
    ["x", "y"].map(|k| grid.and_then(|g| g.get(k)).and_then(Value::as_f64).map_or(1, |v| (v.round() as u32).clamp(1, CELLS_ACROSS)))
}

/// Where each block of cells goes in a grid `across` cells wide: the first free place, row by row, in the order given (the order
/// the game packs in is INFERRED).
pub fn pack(blocks: &[[u32; 2]], across: u32) -> Vec<[u32; 2]> {
    let mut taken: Vec<Vec<bool>> = vec![];
    let across = across.max(1);
    blocks
        .iter()
        .map(|&[w, h]| {
            let w = w.clamp(1, across);
            let h = h.max(1);
            let free = |taken: &[Vec<bool>], x: u32, y: u32| {
                (y..y + h).all(|row| taken.get(row as usize).is_none_or(|r| (x..x + w).all(|col| !r.get(col as usize).copied().unwrap_or(false))))
            };
            // a row below all taken ones is always free
            let (x, y) = (0..=taken.len() as u32).flat_map(|y| (0..=across - w).map(move |x| (x, y))).find(|&(x, y)| free(&taken, x, y)).unwrap_or((0, taken.len() as u32));
            taken.resize(taken.len().max((y + h) as usize), vec![false; across as usize]);
            for row in y..y + h {
                for col in x..x + w {
                    taken[row as usize][col as usize] = true;
                }
            }
            [x, y]
        })
        .collect()
}

fn span(cells: u32) -> f64 {
    f64::from(cells) * CELL_PX + f64::from(cells.saturating_sub(1)) * GAP_PX
}

/// The variables of one side; a side with no panel shows that nothing is chosen.
fn side_vars(vars: &mut HashMap<String, Var>, side: &str, panel: &Panel, cells: &[[u32; 2]]) {
    let mut set = |name: String, v: Var| {
        vars.insert(format!("{side}/{}", name.to_lowercase()), v);
    };
    set("inventoryTabsMenu/display".into(), Var::Bool(true));
    set("inventoryTabsMenu/tabs".into(), Var::Num(panel.tabs.min(MAX_TABS) as f64));
    set("inventoryTabsMenu/selectedIndex".into(), Var::Num(panel.selected as f64));
    set("tabsMenu/display".into(), Var::Bool(true));
    const LIST: &str = "containers/[0000]/listOfItems";
    set(LIST.into(), Var::Num(panel.tiles.len().min(MAX_TILES) as f64));
    set("containers/[0]/capacityUsage".into(), Var::Num(panel.capacity.filter(|c| *c > 0).map_or(0.0, |c| panel.used as f64 / c as f64)));
    for (i, (tile, &[w, h])) in panel.tiles.iter().zip(cells).enumerate().take(MAX_TILES) {
        let item = |name: &str| format!("{LIST}/[{i:04}]/{name}");
        set(item("isFree"), Var::Bool(false));
        set(item("itemsCount"), Var::Num(tile.count as f64));
        set(item("isInventoryContainer"), Var::Bool(tile.container));
        set(item("hologram/dimensionX"), Var::Num(span(w)));
        set(item("hologram/dimensionY"), Var::Num(span(h)));
        set(item("hologram/itemEntityClass"), Var::Str(tile.class.clone()));
    }
}

/// Something worn or carried, or a port with nothing in it: the slot it is shown in (`helmet`, `core`, `shirt`...; `primary`,
/// `secondary`, `sidearm`, `held`, `gadget`, `melee`, `mining`, each also with [`ATTACHED`]; `throwable`, `attachment`,
/// `consumable`) and its class, empty for a free port.  A list shows one entry per thing given for its slot, in their order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Worn {
    pub slot: String,
    pub class: String,
}

/// The variables of one place for a thing: whether something is in it, and what.
fn thing_vars(vars: &mut HashMap<String, Var>, path: &str, class: Option<&str>) {
    let class = class.filter(|c| !c.is_empty());
    let name = |v: &str| format!("{path}/{v}");
    vars.insert(name("id"), Var::Num(if class.is_some() { 1.0 } else { NOTHING }));
    vars.insert(name("isfree"), Var::Bool(class.is_none()));
    if let Some(class) = class {
        vars.insert(name("hologram/itementityclass"), Var::Str(class.to_string()));
    }
}

/// The variables of the equipment slots, of the lists of small slots and of the equipment panel.
fn slot_vars(vars: &mut HashMap<String, Var>, worn: &[Worn]) {
    let of = |slot: &str| worn.iter().filter(|w| w.slot == slot).map(|w| w.class.as_str()).collect::<Vec<_>>();
    for (_, path, slot) in SLOTS {
        thing_vars(vars, &format!("{EQUIPMENT}/{path}"), of(slot).first().copied());
    }
    let entries = |vars: &mut HashMap<String, Var>, list: String, things: &[&str]| {
        vars.insert(list.clone(), Var::Num(things.len() as f64));
        for (i, class) in things.iter().enumerate() {
            thing_vars(vars, &format!("{list}/[{i:04}]"), Some(class));
        }
    };
    for (_, group, length, slot) in LISTS {
        let things = of(slot);
        vars.insert(format!("{LIST_LENGTHS}/{length}/groupitemports"), Var::Num(things.len() as f64));
        entries(vars, format!("{EQUIPMENT}/{group}/groupitemports"), &things);
    }
    for (_, group, slot) in ROWS {
        thing_vars(vars, &format!("{EQUIPMENT}/{group}/itemcontainer"), of(slot).first().copied());
        entries(vars, format!("{EQUIPMENT}/{group}/itemattachments/groupitemports"), &of(&format!("{slot}{ATTACHED}")));
    }
    vars.insert(EXPANDED.into(), Var::Bool(true));
}

/// The slot widget `i` is, as the slot of the things it shows and which of them: the window of an equipment slot, the entry of
/// a list, or the thing or an attachment of a row.
fn slot_at(widgets: &[Json], i: usize) -> Option<(String, usize)> {
    let name = widgets[i]["name"].as_str()?;
    let under = |names: &[&str]| chain(widgets, i).any(|k| names.iter().any(|n| widgets[k]["name"] == *n));
    let nth = || (0..i).filter(|&k| widgets[k]["name"] == widgets[i]["name"] && widgets[k]["parent"] == widgets[i]["parent"]).count();
    let row = || ROWS.iter().find(|r| under(r.0)).map(|r| r.2);
    match name {
        SLOT_WINDOW => SLOTS.iter().find(|s| under(&[s.0])).map(|s| (s.2.to_string(), 0)),
        LIST_ENTRY => LISTS.iter().find(|l| under(&[l.0])).map(|l| (l.3.to_string(), nth())),
        ROW_THING => row().map(|slot| (slot.to_string(), 0)),
        ROW_ATTACHMENT => row().map(|slot| (format!("{slot}{ATTACHED}"), nth())),
        _ => None,
    }
}

/// Marks a widget of a slot that shows something: the slot itself, and the picture of what is in it.
fn place_worn(widgets: &mut [Json], i: usize, worn: &[Worn]) {
    let preview = widgets[i]["name"] == PREVIEW;
    let Some((slot, n)) = chain(widgets, i).find_map(|k| slot_at(widgets, k)) else { return };
    let Some(n) = worn.iter().enumerate().filter(|(_, w)| w.slot == slot).nth(n).filter(|(_, w)| !w.class.is_empty()).map(|w| w.0) else { return };
    if preview {
        widgets[i]["image"] = json!(PICTURE);
        widgets[i]["picture"] = json!({"worn": n});
        widgets[i]["contain"] = json!(true);
    } else if slot_at(widgets, i).is_some() {
        widgets[i]["worn"] = json!(n);
    }
}

/// The index of the widget and of each widget around it.
fn chain(widgets: &[Json], i: usize) -> impl Iterator<Item = usize> + '_ {
    // a parent is before its children, so this ends
    std::iter::successors(Some(i), move |&k| widgets.get(k)?["parent"].as_u64().map(|p| p as usize).filter(|&p| p < k))
}

fn label(en: &str, es: &str, style: Option<&Json>) -> Json {
    let mut o = style.cloned().unwrap_or_else(|| json!({"style": "", "upper": false}));
    o["key"] = json!("");
    o["en"] = json!(en);
    o["es"] = json!(es);
    o
}

/// Which side (0 left, 1 right) a widget is in, if in one.
fn side_of(widgets: &[Json], i: usize) -> Option<usize> {
    chain(widgets, i).find_map(|k| PANELS.iter().position(|p| widgets[k]["name"] == *p))
}

/// The place of widget `i` among the children of `list` with the name `root` that holds it.
fn entry_of(widgets: &[Json], i: usize, list: &str, root: &str) -> Option<usize> {
    let entry = chain(widgets, i).find(|&k| widgets[k]["name"] == root && widgets[k]["parent"].as_u64().is_some_and(|p| widgets.get(p as usize).is_some_and(|w| w["name"] == list)))?;
    Some((0..entry).filter(|&k| widgets[k]["name"] == root && widgets[k]["parent"] == widgets[entry]["parent"]).count())
}

/// The widget a list of tabs copies that holds widget `i`.
fn tab_root(widgets: &[Json], i: usize) -> Option<usize> {
    chain(widgets, i).find(|&k| widgets[k]["parent"].as_u64().is_some_and(|p| widgets.get(p as usize).is_some_and(|w| w["name"] == TAB_LIST)))
}

/// Puts what the records leave to game code onto the flattened widgets.
fn place(widgets: &mut [Json], sides: &[Option<&Panel>; 2], cells: &[Vec<[u32; 2]>; 2], worn: &[Worn]) {
    let places: Vec<Vec<[u32; 2]>> = cells.iter().map(|c| pack(c, CELLS_ACROSS)).collect();
    for i in 0..widgets.len() {
        let name = widgets[i]["name"].as_str().unwrap_or("").to_string();
        if [&LEFT_OUT[..], &SURFACES, &BUTTONS].iter().any(|l| l.contains(&name.as_str())) {
            widgets[i]["active"] = json!(false);
            continue;
        }
        if PANELS.contains(&name.as_str()) {
            widgets[i]["w"] = json!({"v": 1.0, "m": "Percent"});
            widgets[i]["h"] = json!({"v": 1.0, "m": "Percent"});
            continue;
        }
        if HEADER_SIDES.contains(&name.as_str()) {
            // they share the room the text leaves, which keeps it in the middle
            widgets[i]["w"] = json!({"v": 0.0, "m": "Fixed"});
            widgets[i]["grow"] = json!(1.0);
            continue;
        }
        if name == CAPACITY_LINE {
            widgets[i]["w"] = json!({"v": 1.0, "m": "Percent"});
            continue;
        }
        if name == SLOT_LIST {
            widgets[i]["pos"][0] = json!(SLOT_LIST_X);
        }
        if name == ROW_ATTACHMENT {
            // its own colour is the magenta of the records, which the game's styles paint over
            widgets[i]["bg"] = Json::Null;
        }
        let Some(side) = side_of(widgets, i) else {
            place_worn(widgets, i, worn);
            continue;
        };
        let Some(panel) = sides[side] else { continue };
        if name == ITEM_LIST {
            // the list is a grid pack, not a flow: its tiles are put where the pack puts them
            widgets[i]["flex"] = Json::Null;
        } else if name == HEADER_TEXT {
            widgets[i]["label"] = label(&panel.title[0], &panel.title[1], widgets[i].get("label").filter(|l| l.is_object()));
        } else if let Some(n) = CAPACITY_TEXTS.iter().position(|t| *t == name) {
            let text = &panel.capacity_texts()[n];
            widgets[i]["label"] = label(text, text, None);
        }
        if let Some(n) = entry_of(widgets, i, ITEM_LIST, ITEM_ROOT) {
            if name == ITEM_ROOT {
                if let Some(&[x, y]) = places[side].get(n) {
                    widgets[i]["pos"] = json!([f64::from(x) * (CELL_PX + GAP_PX), f64::from(y) * (CELL_PX + GAP_PX)]);
                    widgets[i]["anchor"] = json!([0.0, 0.0]);
                    widgets[i]["pivot"] = json!([0.0, 0.0]);
                    widgets[i]["inLayout"] = json!(false);
                    widgets[i]["item"] = json!([side, n]);
                }
            } else if name == PREVIEW {
                widgets[i]["image"] = json!(PICTURE);
                widgets[i]["picture"] = json!({"item": [side, n]});
                widgets[i]["contain"] = json!(true);
            }
        } else if let Some(root) = tab_root(widgets, i) {
            let tabs = widgets[root]["parent"].clone();
            let n = (0..root).filter(|&k| widgets[k]["parent"] == tabs).count();
            // the sub tabs (categories) are a list of the same name, which is left empty
            if root == i {
                widgets[i]["tab"] = json!([side, n]);
            } else if name == TAB_ICON {
                widgets[i]["image"] = json!(PICTURE);
                widgets[i]["picture"] = json!({"tab": [side, n]});
                widgets[i]["contain"] = json!(true);
            }
        }
    }
}

/// The inventory screen with the player's container on the left and a container that is not theirs on the right (a side given
/// none says that nothing is chosen), what is worn and carried in the slots and the equipment panel on its weapon or `utility`
/// tab, as the JSON of `bbcanvas::canvas_json`; `None` for records without the screen.
pub fn screen_json(d: &Dcb, left: Option<&Panel>, right: Option<&Panel>, worn: &[Worn], utility: bool, loc: TextOf) -> Option<Json> {
    let root = d.find_records(SCREEN_CANVAS, true).first().copied()?;
    let pal = palette(d, &format!("{STYLE_PREFIX}{BRAND}"));
    let sides = [left, right];
    let cells = sides.map(|p| p.map_or_else(Vec::new, |p| p.tiles.iter().take(MAX_TILES).map(|t| cells_of(d, &t.class)).collect()));
    let mut vars = HashMap::from([(CELL.to_lowercase(), Var::Num(CELL_PX)), (GAP.to_lowercase(), Var::Num(GAP_PX))]);
    for (i, panel) in sides.iter().enumerate() {
        if let Some(panel) = panel {
            side_vars(&mut vars, SIDES[i], panel, &cells[i]);
        }
    }
    slot_vars(&mut vars, worn);
    vars.insert(UTILITY_TAB.into(), Var::Bool(utility));
    let ctx = Ctx { d, loc, brand: BRAND.to_string(), palette: pal, vars, deep_styles: true, library_rows: true };
    let mut widgets = flatten(&ctx, root);
    place(&mut widgets, &sides, &cells, worn);
    Some(doc_json(&ctx, "inventory", SCREEN_CANVAS, BRAND, SCREEN_SIZE, widgets, ""))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_take_the_first_free_place_row_by_row() {
        let places = pack(&[[2, 1], [1, 2], [2, 1], [3, 1], [1, 1]], 4);
        assert_eq!(places, vec![[0, 0], [2, 0], [0, 1], [0, 2], [3, 0]]);
        assert_eq!(pack(&[[9, 1], [1, 1]], 4), vec![[0, 0], [0, 1]]);
        assert!(pack(&[], 4).is_empty());
    }

    #[test]
    fn a_slot_says_whether_something_is_worn_in_it() {
        let mut vars = HashMap::new();
        slot_vars(&mut vars, &[Worn { slot: "core".into(), class: "a_core".into() }]);
        let var = |v: &str| vars.get(&format!("looting/playerequipment/{v}"));
        assert_eq!(var("armourgroup/corearmour/id"), Some(&Var::Num(1.0)));
        assert_eq!(var("armourgroup/corearmour/hologram/itementityclass"), Some(&Var::Str("a_core".into())));
        assert_eq!(var("armourgroup/helmetarmour/id"), Some(&Var::Num(NOTHING)));
        assert_eq!(var("undersuit/isfree"), Some(&Var::Bool(true)));
    }

    #[test]
    fn a_worn_thing_is_told_on_its_slot_and_picture() {
        let w = |name: &str, parent: i64| json!({"name": name, "parent": parent});
        let mut widgets = vec![w("canvas_Slot_CoreArmor", -1), w("canvas_Slot", 0), w("ItemModel", 1), w("canvas_Slot_Helmet", -1), w("canvas_Slot", 3)];
        let worn = [Worn { slot: "core".into(), class: "a_core".into() }];
        for i in 0..widgets.len() {
            place_worn(&mut widgets, i, &worn);
        }
        assert_eq!(widgets[1]["worn"], json!(0));
        assert_eq!(widgets[2]["picture"], json!({"worn": 0}));
        assert!(widgets[4]["worn"].is_null());
    }

    #[test]
    fn lists_and_rows_tell_their_things_in_order_and_leave_free_ports() {
        let w = |name: &str, parent: i64| json!({"name": name, "parent": parent});
        let mut widgets = vec![
            w("canvas_SlotList_Throwables", -1),
            w("canvas_Item", 0),
            w("canvas_Item", 0),
            w("canvas_Weapons_Primary", -1),
            w("canvas_MainSlot", 3),
            w("canvas_Attachment", 3),
            w("canvas_Attachment", 3),
            w("ItemModel", 6),
        ];
        let thing = |slot: &str, class: &str| Worn { slot: slot.into(), class: class.into() };
        let worn = [thing("throwable", ""), thing("primary", "a_rifle"), thing("primary+", "a_sight"), thing("throwable", "a_frag"), thing("primary+", "a_magazine")];
        for i in 0..widgets.len() {
            place_worn(&mut widgets, i, &worn);
        }
        assert!(widgets[1]["worn"].is_null());
        assert_eq!([&widgets[2]["worn"], &widgets[4]["worn"], &widgets[5]["worn"], &widgets[6]["worn"]], [&json!(3), &json!(1), &json!(2), &json!(4)]);
        assert_eq!(widgets[7]["picture"], json!({"worn": 4}));
    }

    #[test]
    fn a_list_is_as_long_as_the_ports_given() {
        let mut vars = HashMap::new();
        let free = Worn { slot: "consumable".into(), class: String::new() };
        slot_vars(&mut vars, &[free.clone(), free]);
        assert_eq!(vars.get("inventorygrid/pitinventorygrid/dragequipment/consumablegroup/groupitemports"), Some(&Var::Num(2.0)));
        assert_eq!(vars.get("looting/playerequipment/lootconsumablegroup/groupitemports/[0001]/isfree"), Some(&Var::Bool(true)));
    }

    #[test]
    fn the_capacity_line_says_only_what_is_known() {
        let p = Panel { used: 500, capacity: Some(2000), ..Panel::default() };
        assert_eq!(p.capacity_texts(), ["500 µSCU", "/ 2000 µSCU", "", ""]);
        assert_eq!(Panel { used: 500, ..Panel::default() }.capacity_texts(), ["500 µSCU", "", "", ""]);
    }
}
