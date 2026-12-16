//! Lua fields of one frame and typed list rows (extractions 36 and 37): a
//! field overlay owned by a frame global or keyed child, and `[[lists]]`
//! overlays that type a ScrollBox's rows and their element data. Checked
//! against the stored Forever manifests, which carry the Dialog Keys entries.
mod common;
use common::BoundedCommand;
use std::{path::PathBuf, process::Command};

fn check(label: &str, source: &str) -> std::process::Output {
    let root = std::env::temp_dir().join(format!("selu-lists-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("selu.toml"),
        "[addon]\nname = \"Lists\"\ntargets = [\"wowf\"]\n[build]\nstrict_api = true\n",
    )
    .unwrap();
    std::fs::write(root.join("src/main.selu"), source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_selu"))
        .arg("check")
        .arg(&root)
        .arg("--manifest-dir")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../manifests"))
        .bounded_output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    out
}

fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

#[test]
fn frame_fields_and_typed_rows_check() {
    let out = check(
        "ok",
        r#"
function probe() {
  // A field Blizzard assigns on one frame, and on a template's frames.
  for (const [button, _active] of QuestFrameGreetingPanel.titleButtonPool.EnumerateActive()) {
    print(readable(button.GetID()));
  }
  const which: string? = StaticPopup1.which;
  print(which);
  // A list's rows carry their element data.
  for (const row of GossipFrame.GreetingPanel.ScrollBox.GetFrames()) {
    const data = row.GetElementData();
    const kind: number = data.buttonType;
    const info = data.info;
    if (info != null) { print(kind, info.questID, info.gossipOptionID); }
  }
  GossipFrame.GreetingPanel.ScrollBox.ForEachFrame((row) => { print(row.GetElementData().index); });
  // A child the frame gets from a shared template, named through the frame.
  for (const row of LootFrame.ScrollBox.GetFrames()) {
    const slot: number = row.GetElementData().slotIndex;
    print(slot);
  }
  print(GetCurrentKeyBoardFocus());
  // Extraction 38: nested template-child lists, primitive & tree-node element data,
  // and frame/mixin Lua fields for Dialog Keys registry windows.
  const mailID: number? = InboxFrame.openMailID;
  if (mailID != null) {
    print(InboxItemCanDelete(mailID));
    const [itemName] = GetInboxItem(mailID, 1);
    print(itemName);
  }
  for (const row of ClassTrainerFrame.ScrollBox.GetFrames()) {
    const data = row.GetElementData().GetData();
    if (data.categoryInfo == null) { print(data.skillIndex, readable(row.name.GetText()), row.icon); }
  }
  for (const row of AuctionHouseFrame.ItemBuyFrame.ItemList.ScrollBox.GetFrames()) {
    const idx: number = row.GetElementData();
    const rd = row.GetRowData();
    print(idx, rd != null ? rd.auctionID : null);
  }
  for (const row of AuctionHouseFrame.BrowseResultsFrame.ItemList.ScrollBox.GetFrames()) {
    const rd = row.GetRowData();
    print(rd != null && rd.itemKey != null ? rd.itemKey.itemID : null);
  }
  for (const row of AuctionHouseFrame.CategoriesList.ScrollBox.GetFrames()) {
    print(row.GetElementData().name);
  }
  for (const row of ProfessionsFrame.CraftingPage.RecipeList.ScrollBox.GetFrames()) {
    const info = row.GetElementData().GetData().recipeInfo;
    if (info != null) { print(info.recipeID, row.SkillUps); }
  }
  print(ProfessionsFrame.CraftingPage.CreateButton, ProfessionsFrame.CraftingPage.CreateAllButton);
  const macroCount: number? = MacroFrame.MacroSelector.numMacros;
  for (const row of MacroFrame.MacroSelector.ScrollBox.GetFrames()) {
    const slot: number = row.GetElementData();
    print(macroCount, slot);
  }
  const spellTab: number? = PlayerSpellsFrame.SpellBookFrame.CategoryTabSystem.selectedTabID;
  print(spellTab);
  const socialTab: number? = SocialUIFrame.selectedTab;
  const socialData = SocialUIFrame.availableTabData;
  if (socialData != null) {
    for (const entry of socialData) { print(socialTab, SocialUIFrame.GetTabByType(entry.tabType)); }
  }
  const roll: number? = GroupLootFrame1.rollID;
  print(roll, GroupLootFrame1.LootButtonContainer.NeedButton);
  // Extraction 39: Graphics Settings helpers and Settings category navigation.
  const sup: number? = IsGraphicsSettingValueSupported("graphicsShadowQuality", 3, false);
  const mapped: number? = GetGraphicsCVarValueForQualityLevel("graphicsShadowQuality", 5, false);
  const cats = SettingsPanel.GetAllCategories();
  for (const cat of cats) {
    if (readable(cat.GetName()) == GAMEPAD_LABEL) {
      const id = readable(cat.GetID());
      if (id != null) { Settings.OpenToCategory(id); }
    }
  }
  const directCat = Settings.GetCategory("Gamepad");
  print(sup, mapped, directCat != null ? directCat.GetID() : null);
  // Extraction 40: Blizzard UI Skins (M10) callback registries, HUD/unit/action-bar/chat/
  // world-map/objective-tracker/mail/dialog overlays.
  EventRegistry.RegisterCallback("CollectionsJournal.TabSet", () => {}, UIParent);
  CVarCallbackRegistry.RegisterCallback("rotateMinimap", () => {}, UIParent);
  const stackMulti: boolean? = StackSplitFrame.isMultiStack;
  const pageNum: number? = InboxFrame.pageNum;
  const spellbar: StatusBar? = TargetFrame.spellbar;
  const tot = TargetFrame.totFrame;
  const totUnit: string? = tot != null ? tot.unit : null;
  const pm = PartyFrame.GetPartyMemberFrame(1);
  if (pm != null) {
    allowTaint("test", hook(pm, "ToPlayerArt", (_s) => {}));
    allowTaint("test", hook(pm, "UpdateArt", (_s) => {}));
    print(pm.unit);
  }
  const manaColor = PowerBarColor.get("MANA");
  const [hr, hg, hb] = ACTIONBAR_HOTKEY_FONT_COLOR.GetRGB();
  print(stackMulti, pageNum, spellbar, totUnit, manaColor != null ? manaColor.r : 0, hr, hg, hb);
  print(DEFAULT_CHATFRAME_COLOR.r, CHAT_FRAME_TEXTURES.length);
  const b1: Button? = StaticPopup1.GetButton1();
  const b4: Button? = StaticPopup1.GetButton4();
  print(b1, b4);
  const containers = UIWidgetManager.registeredWidgetContainers;
  if (containers != null) {
    for (const [container, _ok] of containers) {
      const frames = container.widgetFrames;
      if (frames != null) {
        for (const [id, f] of frames) { print(id, f); }
      }
    }
  }
  const hpool = QuestScrollFrame.headerFramePool;
  if (hpool != null) { for (const [btn] of hpool.EnumerateActive()) { print(btn); } }
  const bpool = QuestScrollFrame.Contents.buttonPool;
  if (bpool != null) { for (const [btn] of bpool.EnumerateActive()) { print(btn); } }
  const ab = MainActionBar.actionButtons;
  if (ab != null) { for (const btn of ab) { allowTaint("test", hook(btn, "UpdateButtonArt", (_s) => {})); } }
  const hdiv = MainActionBar.HorizontalDividersPool;
  if (hdiv != null) { for (const [d] of hdiv.EnumerateActive()) { print(d); } }
  const sbars = MainStatusTrackingBarContainer.bars;
  if (sbars != null) { for (const b of sbars) { print(b.StatusBar); } }
  // Extraction 41: ActionBarActionButtonMixin.action & SecureActionButtonMixin.CalculateAction
  // propagated through frameFamily(...) template closure on ActionBarButtonTemplate.
  const mainBtn: ActionBarButtonTemplate? = frameFamily("ActionButton", 1);
  if (mainBtn != null) {
    const slot: number? = mainBtn.action;
    const calc: number = mainBtn.CalculateAction();
    print(slot, calc);
  }
  const barBtn: ActionBarButtonTemplate? = frameFamily("MultiBarBottomLeftButton", 1);
  if (barBtn != null) {
    const slot: number? = barBtn.action;
    const calc: number = barBtn.CalculateAction("LeftButton");
    print(slot, calc);
  }
  const bar5Btn: ActionBarButtonTemplate? = frameFamily("MultiBar5Button", 1);
  if (bar5Btn != null) { print(readable(bar5Btn.action), bar5Btn.CalculateAction()); }
}
probe();
"#,
    );
    assert!(out.status.success(), "{}", text(&out));
}

#[test]
fn rows_of_other_lists_and_plain_frames_stay_closed() {
    // The same template child on another frame has no typed rows, and a
    // plain frame has no element data.
    let out = check(
        "closed",
        r#"
function probe(frame: Frame) {
  print(frame.GetElementData());
}
probe(UIParent);
"#,
    );
    assert!(!out.status.success());
    assert!(text(&out).contains("SELU0582"), "{}", text(&out));
    // A frame field is read-only.
    let out = check(
        "readonly",
        r#"
function probe() { StaticPopup1.which = "X"; }
probe();
"#,
    );
    assert!(!out.status.success(), "{}", text(&out));
}

#[test]
fn action_button_families_keep_template_members_across_products() {
    let root = std::env::temp_dir().join(format!("selu-action-multi-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("selu.toml"),
        "[addon]\nname = \"ActionMulti\"\ntargets = [\"wow\", \"wowf\", \"wow_classic_era\"]\n[build]\nstrict_api = true\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/main.selu"),
        r#"
function slotOf(btn: ActionBarButtonTemplate): number? {
  const fromField = readable(btn.action);
  if (fromField != null) { return fromField; }
  return readable(btn.CalculateAction());
}
const b0: ActionBarButtonTemplate? = frameFamily("ActionButton", 1);
const b1: ActionBarButtonTemplate? = frameFamily("MultiBarBottomLeftButton", 1);
if (b0 != null) { print(slotOf(b0)); }
if (b1 != null) { print(slotOf(b1)); }
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_selu"))
        .arg("check")
        .arg(&root)
        .arg("--manifest-dir")
        .arg(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../manifests"))
        .bounded_output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&root);
    assert!(out.status.success(), "{}", text(&out));
}
