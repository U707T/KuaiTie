//! Native interaction layer. All persistence goes through kuaitie-core; the
//! window never opens the original uTools LevelDB. No network is used.
use crate::view;
use anyhow::{anyhow, Context, Result};
use crate::view::Palette;
use eframe::egui::{self, Align, Align2, Color32, CornerRadius, Frame, Key, Layout, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui, Vec2};
use kuaitie_core::{normalize_capture, Engine, Item, Tag};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAIN_SCROLL: &str = "kuaitie-note-list";
const TAG_SCROLL: &str = "kuaitie-tag-list";
const SEARCH_ID: &str = "kuaite-search";
const EDIT_CONTENT: &str = "kuaite-edit-content";
const EDIT_REMARK: &str = "kuaite-edit-remark";
const EDIT_TAGS: &str = "kuaite-edit-tags";
const EDIT_LANG: &str = "kuaite-edit-lang";
const EDIT_TAG_FILTER: &str = "kuaite-edit-tagfilter";
const EDIT_LANG_FILTER: &str = "kuaite-edit-langfilter";
const HOTKEY_ID: u32 = 0x4b54;

/// A stable list of original highlight.js language IDs/names for the editor.
pub const LANGS: &[(&str, &str)] = &[
    ("bash","Bash"),("c","C"),("cpp","C++"),("csharp","C#"),("css","CSS"),("diff","Diff"),("go","Go"),("html","HTML, XML"),("ini","INI"),("java","Java"),("javascript","JavaScript"),("json","JSON"),("kotlin","Kotlin"),("less","Less"),("lua","Lua"),("makefile","Makefile"),("markdown","Markdown"),("objectivec","Objective-C"),("perl","Perl"),("php","PHP"),("plaintext","Plain text"),("python","Python"),("r","R"),("ruby","Ruby"),("rust","Rust"),("scss","SCSS"),("shell","Shell Session"),("sql","SQL"),("swift","Swift"),("typescript","TypeScript"),("xml","XML"),("yaml","YAML")
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode { All, Untagged, Tag }
impl Mode {
    fn key(self)->&'static str{ match self {Self::All=>"all",Self::Untagged=>"empty",Self::Tag=>"tag"} }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ViewMode { Normal, Trash, Import }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dialog { Note, Batch, Tag, DeleteItems, DeleteTag, Import }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind { Info, Success, Warning, Error }
struct Toast { text: String, kind: ToastKind, until: Instant }
struct NoteForm {
    id: Option<String>, content: String, remark: String, selected_tags: Vec<String>,
    tag_query: String, lang_query: String, code_lang: String, lang_menu: bool,
    image: Option<ImageDraft>, original_image: bool, focus_pending: bool,
}
struct ImageDraft { rgba: Vec<u8>, width: usize, height: usize, png: Vec<u8>, mime: &'static str }
impl ImageDraft {
    fn new(rgba: Vec<u8>, width: usize, height: usize, png: Vec<u8>, mime: &'static str) -> Self { Self{rgba,width,height,png,mime} }
    fn from_encoded(bytes: &[u8], mime: &'static str)->Result<Self>{
        let decoded=image::load_from_memory(bytes).context("图片解码失败")?;
        let rgba=decoded.to_rgba8(); let (w,h)=rgba.dimensions();
        let mut png=Vec::new();
        {let enc=image::codecs::png::PngEncoder::new(&mut png);image::ImageEncoder::write_image(enc,rgba.as_raw(),w,h,image::ExtendedColorType::Rgba8)?;}
        Ok(Self::new(rgba.into_raw(),w as usize,h as usize,png,mime))
    }
    fn from_file(path:&Path)->Result<Self>{
        let meta=std::fs::metadata(path)?; if meta.len()>kuaitie_core::MAX_IMAGE_BYTES {return Err(anyhow!("图片大小超过 10 M"));}
        let bytes=std::fs::read(path)?;
        let mime=if bytes.starts_with(b"\x89PNG\r\n\x1a\n"){"image/png"}else if bytes.starts_with(&[0xff,0xd8,0xff]){"image/jpeg"}else{return Err(anyhow!("只支持 png、jpg 图片文件"));};
        let draft=Self::from_encoded(&bytes,mime)?;
        if draft.png.len()>kuaitie_core::MAX_IMAGE_BYTES as usize {return Err(anyhow!("图片大小超过 10 M"));}
        Ok(draft)
    }
    fn texture(&self,ctx:&egui::Context)->egui::TextureHandle{
        ctx.load_texture("kuaite-editor-image",egui::ColorImage::from_rgba_unmultiplied([self.width,self.height],&self.rgba),egui::TextureOptions::LINEAR)
    }
}

pub struct KuaiTie {
    engine: Option<Engine>, data_root: PathBuf, startup_error: Option<String>,
    items: Vec<Item>, tags: Vec<(Tag,i64)>, pins: HashMap<String,Vec<String>>, results: Vec<Item>,
    mode: Mode, tag_code: String, query: String, selected: usize, page: usize,
    batch: bool, batch_ids: HashSet<String>, view: ViewMode, busy: bool,
    dark: bool, preferred_theme: Option<bool>,
    dialog: Option<Dialog>, form: Option<NoteForm>, form_key: u64,
    tag_form: String, tag_edit: Option<String>, batch_form: String, batch_tag_query: String, delete_ids: Vec<String>,
    menu_note: Option<(String,egui::Pos2)>, menu_tag: Option<(String,egui::Pos2)>,
    toast: Option<Toast>, textures: HashMap<String,egui::TextureHandle>, code_cache: HashMap<String,std::sync::Arc<egui::Galley>>,
    hotkey: crate::platform::Hotkey, hotkey_input: String, hotkey_saved: bool,
    focus_search: bool, scroll_to_selected: bool, scroll_reset: bool, last_theme: Option<bool>,
    show_help: bool, import_path: String, import_report: Option<String>,
    settings: Settings, storage_warning: Option<String>,
}
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct Settings { dark: Option<bool>, hotkey: String, hide_on_copy: bool, auto_paste: bool }
impl Default for Settings { fn default()->Self{Self{dark:None,hotkey:crate::hotkeys::DEFAULT_HOTKEY.into(),hide_on_copy:true,auto_paste:true}} }

fn load_settings(path:&Path)->Settings{
    std::fs::read(path).ok().and_then(|b|serde_json::from_slice(&b).ok()).unwrap_or_default()
}

impl KuaiTie {
    pub fn new(cc:&eframe::CreationContext<'_>,args:Vec<String>)->Result<Self>{
        let root=args.windows(2).find(|w|w[0]=="--data").map(|w|PathBuf::from(&w[1])).unwrap_or_else(||std::env::var_os("KUAITE_DATA").map(PathBuf::from).unwrap_or_else(||default_data_root()));
        Self::new_with_root(&cc.egui_ctx,root)
    }
    pub fn new_with_root(ctx:&egui::Context,root:PathBuf)->Result<Self>{
        view::install(ctx);
        let db_path=root.join("kuaitie.db"); let settings=load_settings(&root.join("settings.json"));
        let preferred=settings.dark.or_else(||ctx.system_theme().map(|t|t==egui::Theme::Dark));
        let mut engine=match Engine::open(&db_path){Ok(e)=>Some(e),Err(e)=>{let _=std::fs::create_dir_all(&root);return Err(e.context("无法打开 KuaiTie 数据目录"));}};
        let mut startup_error=None;
        if let Some(e)=engine.as_ref(){if let Err(err)=e.integrity_check(){startup_error=Some(format!("数据库校验失败：{err:#}"));engine=None;}}
        let mut app=Self{
            engine,data_root:root,startup_error,items:Vec::new(),tags:Vec::new(),pins:HashMap::new(),results:Vec::new(),mode:Mode::All,tag_code:String::new(),query:String::new(),selected:0,page:1,batch:false,batch_ids:HashSet::new(),view:ViewMode::Normal,busy:false,dark:preferred.unwrap_or(false),preferred_theme:preferred,
            dialog:None,form:None,form_key:0,tag_form:String::new(),tag_edit:None,batch_form:String::new(),batch_tag_query:String::new(),delete_ids:Vec::new(),menu_note:None,menu_tag:None,toast:None,textures:HashMap::new(),code_cache:HashMap::new(),hotkey:crate::platform::Hotkey::new(),hotkey_input:settings.hotkey.clone(),hotkey_saved:true,focus_search:true,scroll_to_selected:false,scroll_reset:true,last_theme:preferred,show_help:false,import_path:String::new(),import_report:None,settings,storage_warning:None,
        };
        if let Err(e)=app.hotkey.register(&app.hotkey_input){app.toast(ToastKind::Warning,format!("{e}；仍可使用窗口内快捷键"));}
        app.refresh(); Ok(app)
    }
    fn toast(&mut self,kind:ToastKind,text:impl Into<String>){self.toast=Some(Toast{text:text.into(),kind,until:Instant::now()+Duration::from_secs(4)});}
    fn error(&mut self,prefix:&str,e:anyhow::Error){self.toast(ToastKind::Error,format!("{prefix}：{e:#}"));}
    fn refresh(&mut self){
        let Some(e)=self.engine.as_ref() else{return;};
        let loaded=(||->Result<(Vec<Item>,Vec<(Tag,i64)>,HashMap<String,Vec<String>>)>{
            e.integrity_check()?;
            let tags=e.tags_with_counts()?; let mut pins=HashMap::new();
            for (t,_) in &tags {pins.insert(t.code.clone(),e.pin_ids(&t.code)?);}
            let results=e.query("","",usize::MAX)?;
            Ok((results,tags,pins))
        })();
        match loaded {Ok((items,tags,pins))=>{self.items=items;self.tags=tags;self.pins=pins;self.apply_filter();},Err(e)=>self.error("读取失败",e)}
    }
    fn active_tag(&self)->&str{match self.mode{Mode::All=>"",Mode::Untagged=>"empty",Mode::Tag=>&self.tag_code}}
    fn apply_filter(&mut self){
        let mut rows:Vec<Item>=self.items.iter().filter(|i|item_matches(i,&self.query,self.mode,&self.tag_code)).cloned().collect();
        if self.mode==Mode::Tag { let pins=self.pins.get(&self.tag_code).cloned().unwrap_or_default(); rows.sort_by_key(|i|pins.iter().position(|id|id==&i.id)); }
        self.results=rows;
        if self.selected>=self.results.len(){self.selected=0;}
        let max=(self.results.len()+view::PAGE-1)/view::PAGE;
        self.page=self.page.clamp(1,max.max(1));
    }
    fn selected_item(&self)->Option<&Item>{self.results.get(self.selected)}
    fn show_pins(&self,id:&str)->bool{self.pins.get(self.active_tag()).is_some_and(|v|v.contains(&id.to_string()))}
    fn pinned_ids(&self)->Vec<String>{self.pins.get(self.active_tag()).cloned().unwrap_or_default()}
    fn tag_label(&self,code:&str)->String{self.tags.iter().find(|(t,_)|t.code==code).map(|(t,_)|t.name.clone()).unwrap_or_else(||code.into())}
    fn tag_count(&self,code:&str)->i64{self.tags.iter().find(|(t,_)|t.code==code).map_or(0,|(_,n)|*n)}
    fn set_mode(&mut self,mode:Mode,tag:String){self.mode=mode;self.tag_code=tag;self.batch=false;self.batch_ids.clear();self.menu_note=None;self.menu_tag=None;self.selected=0;self.page=1;self.apply_filter();self.scroll_to_selected=false;self.scroll_reset=true;}
    fn load_scroll_cleared(&mut self,_ctx:&egui::Context){}

    fn set_query(&mut self,q:String){self.query=q;self.selected=0;self.page=1;self.batch=false;self.batch_ids.clear();self.apply_filter();}
    fn select(&mut self,i:usize){if i<self.results.len(){self.selected=i;}}
    fn load_textures(&mut self,ctx:&egui::Context){
        let Some(e)=self.engine.as_ref() else{return;};
        let needed:HashSet<&str>=self.results.iter().filter(|i|i.kind=="image"&&i.created_ms>0).map(|i|i.image_digest.as_str()).collect();
        self.textures.retain(|k,_|needed.contains(k.as_str()));
        self.code_cache.retain(|k,_|{let id=k.split(':').next().unwrap_or("");self.results.iter().any(|i|i.id==id)});
        if self.code_cache.len()>128{self.code_cache.clear();}
        if self.textures.len()>96 {self.textures.clear();}
        for digest in needed {
            if self.textures.contains_key(digest){continue;}
            let loaded=e.attachment_bytes(digest).ok().and_then(|bytes|image::load_from_memory(&bytes).ok());
            if let Some(img)=loaded {let rgba=img.to_rgba8();let (w,h)=rgba.dimensions();if w>0&&h>0&&w<=8192&&h<=8192 {let tex=ctx.load_texture(format!("kuaite-img-{digest}"),egui::ColorImage::from_rgba_unmultiplied([w as usize,h as usize],rgba.as_raw()),egui::TextureOptions::LINEAR);self.textures.insert(digest.to_string(),tex);}}
        }
    }
    fn commit_search(&mut self,ctx:&egui::Context){let q=self.query.clone();let current=self.selected_item().map(|i|i.id.clone());self.set_query(q);if let Some(id)=current{self.selected=self.results.iter().position(|i|i.id==id).unwrap_or(0);}if self.query.is_empty(){ctx.memory_mut(|m|{m.request_focus(egui::Id::new(SEARCH_ID));});}}
    fn copy(&mut self,ctx:&egui::Context,item:&Item,copy_line:Option<String>,paste:bool){
        let Some(e)=self.engine.as_ref() else{return;};
        let result:Result<()>=(||{
            match item.kind.as_str(){
                "image"=>{let bytes=e.attachment_bytes(&item.image_digest)?;let decoded=image::load_from_memory(&bytes)?;let rgba=decoded.to_rgba8();let (w,h)=rgba.dimensions();crate::platform::set_clipboard(crate::platform::ClipboardData::Image{width:w as usize,height:h as usize,rgba:rgba.into_raw()})},
                _=>crate::platform::set_clipboard(crate::platform::ClipboardData::Text(copy_line.clone().unwrap_or_else(||item.content.clone()))),
            }
        })();
        match result {Ok(())=>{
            let copied=copy_line.is_none();
            if let Err(err)=e.record_use(&item.id){self.error("使用记录失败",err);}
            let selected_id=item.id.clone();self.refresh();
            if let Some(pos)=self.results.iter().position(|i|i.id==selected_id){self.selected=pos;}
            if copied && self.settings.hide_on_copy {ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));}
            if copied && paste && self.settings.auto_paste {crate::platform::paste_foreground();}
            self.toast(ToastKind::Success,if copy_line.is_some(){"该行文本已复制"}else if paste{"已复制并发送 Ctrl+V"}else{"已复制"});
        },Err(e)=>self.error("复制失败",e)}
    }
    fn open_new(&mut self){self.dialog=Some(Dialog::Note);self.form_key+=1;self.form=Some(NoteForm{id:None,content:String::new(),remark:String::new(),selected_tags:if self.mode==Mode::Tag&&!self.tag_code.is_empty(){vec![self.tag_code.clone()]}else{Vec::new()},tag_query:String::new(),lang_query:String::new(),code_lang:String::new(),lang_menu:false,image:None,original_image:false ,focus_pending:true});}
    fn open_edit(&mut self,id:&str){
        let Some(item)=self.items.iter().find(|i|i.id==id).cloned() else{return;};
        let image=if item.kind=="image"{
            self.engine.as_ref().and_then(|e|e.attachment_bytes(&item.image_digest).ok()).and_then(|b|ImageDraft::from_encoded(&b,if item.image_mime=="image/png"{"image/png"}else{"image/jpeg"}).ok())
        }else{None};
        self.form_key+=1;self.dialog=Some(Dialog::Note);self.menu_note=None;
        self.form=Some(NoteForm{id:Some(item.id),content:item.content,remark:item.remark,selected_tags:item.tags,code_lang:item.code_lang,tag_query:String::new(),lang_query:String::new(),lang_menu:false,image,original_image:item.kind=="image" ,focus_pending:true});
    }
    fn save_form(&mut self,ctx:&egui::Context){
        let Some(e)=self.engine.as_ref() else{return;};
        let Some(form)=self.form.as_ref() else{return;};
        let result:Result<Option<String>>=(||{ if let Some(image)=&form.image {
            if form.id.is_none() || !form.original_image {
                if let Some(id)=&form.id {e.update_image_item(id,&image.png,image.mime,&form.remark,&form.selected_tags)?;} else {e.add_image_bytes(&image.png,image.mime,&form.remark,&form.selected_tags)?;}
            }else if let Some(id)=&form.id {
                let old=e.get_item(id)?.ok_or_else(||anyhow!("记录不存在"))?;
                if old.image_digest!=kuaitie_core::sha256(&image.png)||old.remark!=form.remark.trim()||old.tags!=form.selected_tags {
                    // Same encoded image, changed metadata: keep the original
                    // attachment bytes and still use the shared image path.
                    e.update_image_item(id,&image.png,image.mime,&form.remark,&form.selected_tags)?;
                }
            }
            Ok(None)
        }else if let Some(id)=&form.id {e.update_item(id,&form.content,&form.remark,&form.selected_tags,&form.code_lang)?;Ok(Some(id.clone()))}
        else {Ok(Some(e.add_text(&form.content,&form.remark,&form.selected_tags,&form.code_lang)?.id))} })();
        match result {Ok(id)=>{self.dialog=None;self.form=None;self.refresh();if let Some(id)=id{if let Some(i)=self.results.iter().position(|x|x.id==id){self.selected=i;}}self.toast(ToastKind::Success,"记录已保存");ctx.memory_mut(|m|m.request_focus(egui::Id::new(SEARCH_ID)));},Err(e)=>self.error("保存失败",e)}
    }
    fn delete_confirm(&mut self,ids:Vec<String>){if ids.is_empty(){self.toast(ToastKind::Warning,"还未选中记录");return;}self.delete_ids=ids;self.dialog=Some(Dialog::DeleteItems);}
    fn delete_selected(&mut self){let Some(e)=self.engine.as_ref() else{return;};let ids=std::mem::take(&mut self.delete_ids);match e.delete_items(&ids){Ok(_)=>{self.dialog=None;self.batch=false;self.batch_ids.clear();self.menu_note=None;self.refresh();self.toast(ToastKind::Success,"已删除所选记录");},Err(err)=>self.error("删除失败",err)}}
    fn delete_tag_confirm(&mut self,code:&str){self.tag_edit=Some(code.to_string());self.dialog=Some(Dialog::DeleteTag);self.menu_tag=None;}
    fn delete_tag_submit(&mut self){let Some(code)=self.tag_edit.take() else{return;};let Some(e)=self.engine.as_ref() else{return;};match e.delete_tag(&code){Ok(())=>{self.dialog=None;if self.tag_code==code{self.mode=Mode::All;self.tag_code.clear();}self.refresh();self.toast(ToastKind::Success,"已删除标签及其引用");},Err(err)=>self.error("删除标签出错",err)}}
    fn save_tag(&mut self){let Some(e)=self.engine.as_ref() else{return;};let r=if let Some(old)=self.tag_edit.clone(){e.rename_tag(&old,&self.tag_form)}else{e.add_tag(&self.tag_form)};match r{Ok(t)=>{if self.tag_code!=t.code&&self.tag_edit.as_ref()==Some(&self.tag_code){self.tag_code=t.code.clone();}self.tag_edit=None;self.dialog=None;self.refresh();self.toast(ToastKind::Success,"标签已保存");},Err(err)=>{self.toast(ToastKind::Error,format!("{err}"));}}
    }
    fn do_batch(&mut self){let Some(e)=self.engine.as_ref() else{return;};let mut ids:Vec<String>=self.batch_ids.iter().cloned().collect();ids.sort();let selected=self.batch_form.trim();if selected.is_empty(){self.toast(ToastKind::Warning,"请选择要追加的标签");return;}match e.batch_add_tags(&ids,&[selected.to_string()]){Ok(_)=>{self.dialog=None;self.batch=false;self.batch_ids.clear();self.batch_form.clear();self.refresh();self.toast(ToastKind::Success,"已为所选记录追加标签");},Err(err)=>self.error("批量编辑失败",err)}}
    fn pin(&mut self,id:&str){let Some(e)=self.engine.as_ref() else{return;};if self.active_tag().is_empty()||self.mode==Mode::Untagged{return;}let mut ids=self.pinned_ids();if let Some(pos)=ids.iter().position(|x|x==id){ids.remove(pos);}ids.insert(0,id.to_string());if let Err(err)=e.set_pins(self.active_tag(),&ids){self.error("置顶失败",err);}self.menu_note=None;self.refresh();}
    fn unpin(&mut self,id:&str){let Some(e)=self.engine.as_ref() else{return;};let ids:Vec<String>=self.pinned_ids().into_iter().filter(|x|x!=id).collect();if let Err(err)=e.set_pins(self.active_tag(),&ids){self.error("取消置顶失败",err);}self.menu_note=None;self.refresh();}
    fn save_settings(&mut self){let path=self.data_root.join("settings.json");if let Some(parent)=path.parent(){if let Err(e)=std::fs::create_dir_all(parent){self.storage_warning=Some(format!("设置目录创建失败：{e}"));return;}}if let Ok(bytes)=serde_json::to_vec_pretty(&self.settings){let tmp=path.with_extension("saving");if let Err(e)=std::fs::write(&tmp,&bytes).and_then(|_|std::fs::rename(&tmp,&path)){self.storage_warning=Some(format!("设置未写入：{e}"));}}}
    fn choose_file(&mut self,ctx:&egui::Context){
        let Some(form)=self.form.as_mut() else{return;};
        let picked=rfd::FileDialog::new().add_filter("图片", &["png","jpg","jpeg"]).set_title("选择图片").pick_file();
        if let Some(path)=picked{match ImageDraft::from_file(&path){Ok(d)=>{if !form.content.is_empty(){let c=std::mem::take(&mut form.content);form.remark=format!("{} {}",form.remark,c.replace("\r\n"," ").replace('\n'," ").trim()).trim().to_string();}form.image=Some(d);},Err(e)=>self.error("读取图片失败",e)}}
        ctx.request_repaint();
    }
    fn capture(&mut self,ctx:&egui::Context){
        #[cfg(windows)]
        match crate::platform::capture_screen(){Ok((w,h,png,mime))=>{
            let decoded=image::load_from_memory(&png).ok().map(|i|i.to_rgba8());
            if let (Some(form),Some(rgba))=(self.form.as_mut(),decoded){let (iw,ih)=rgba.dimensions();if !form.content.is_empty(){let c=std::mem::take(&mut form.content);form.remark=format!("{} {}",form.remark,c.replace("\r\n"," ").replace('\n'," ").trim()).trim().to_string();}form.image=Some(ImageDraft::new(rgba.into_raw(),w,h,png,mime));ctx.request_repaint();}
        },Err(e)=>self.error("屏幕截图失败",e)}
        #[cfg(not(windows))]
        {let _=(ctx,"屏幕截图仅支持 Windows");}
    }
    fn start_import(&mut self,path:PathBuf){
        let target=self.data_root.clone();
        if self.items.is_empty(){self.do_import(path);return;}
        // Import is a whole-database replacement. Preserve existing data before
        // replacement and make the user explicitly confirm the target path.
        self.import_path=path.to_string_lossy().to_string();
        self.dialog=Some(Dialog::Import);self.import_report=None;
        let _=target;
    }
    fn do_import(&mut self,path:PathBuf){
        let Some(e)=self.engine.as_mut() else{return;};
        if !self.items.is_empty(){
            // Never overwrite the only local copy. Keep a complete backup in
            // the app data directory before changing the database.
            let stamp=chrono::Local::now().format("%Y%m%d-%H%M%S");
            let backup=self.data_root.join(format!("before-import-{stamp}.json"));
            if let Err(err)=e.export_json(&backup){self.error("导入前备份失败",err);return;}
        }
        match e.import_file(&path){Ok(report)=>{self.dialog=None;self.view=ViewMode::Normal;self.mode=Mode::All;self.tag_code.clear();self.query.clear();self.refresh();self.import_report=Some(format!("已导入 {} 条记录、{} 个标签、{} 个附件。",report.counts.items,report.counts.tags,report.counts.attachments));self.toast(ToastKind::Success,"备份导入成功");},Err(err)=>self.error("导入失败（原记录保留）",err)}
    }
    fn poll_hotkey(&mut self,ctx:&egui::Context){
        while let Ok(event)=global_hotkey::GlobalHotKeyEvent::receiver().try_recv(){
            if event.id()==HOTKEY_ID&&event.state()==global_hotkey::HotKeyState::Pressed{
                if self.dialog.is_some(){continue;}
                if self.busy{self.busy=false;ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));ctx.send_viewport_cmd(egui::ViewportCommand::Focus);self.focus_search=true;}
                else{
                    if self.mode==Mode::Tag && !self.query.is_empty(){self.query.clear();self.apply_filter();}
                    let pinned=self.pinned_ids();
                    self.query.clear();self.apply_filter();
                    let is_auto_pin=self.mode==Mode::Tag && self.results.len()==1 && pinned.len()==1 && pinned.first()==self.results.first().map(|i|&i.id);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    self.busy=true;self.batch=false;self.batch_ids.clear();self.menu_note=None;
                    if is_auto_pin {let item=self.results[0].clone();self.copy(ctx,&item,None,true);}
                    else {ctx.send_viewport_cmd(egui::ViewportCommand::Focus);ctx.send_viewport_cmd(egui::ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));self.focus_search=true;}
                }
            }
        }
        if let Some(t)=&self.toast{if Instant::now()>=t.until{self.toast=None;ctx.request_repaint_after(Duration::from_millis(300));}}
    }
    fn keyboard(&mut self,ctx:&egui::Context){
        if self.dialog.is_some(){return;}
        let search_focus=ctx.memory(|m|m.has_focus(egui::Id::new(SEARCH_ID)));
        let typing=ctx.wants_keyboard_input();
        let (enter,up,down,left,right,esc)=ctx.input(|i|{
            (i.key_pressed(Key::Enter),i.key_pressed(Key::ArrowUp),i.key_pressed(Key::ArrowDown),i.key_pressed(Key::ArrowLeft),i.key_pressed(Key::ArrowRight),i.key_pressed(Key::Escape))
        });
        let mods=ctx.input(|i|i.modifiers);
        let new_shortcut=ctx.input_mut(|i|i.consume_key(egui::Modifiers::COMMAND,Key::N));
        let edit_shortcut=ctx.input_mut(|i|i.consume_key(egui::Modifiers::COMMAND,Key::E));
        let del_shortcut=ctx.input_mut(|i|i.consume_key(egui::Modifiers::NONE,Key::Delete));
        let copy_shortcut=if !typing&&!search_focus{ctx.input_mut(|i|i.consume_key(egui::Modifiers::COMMAND,Key::C))}else{false};
        let comma=ctx.input_mut(|i|i.consume_key(egui::Modifiers::COMMAND,Key::Comma));
        if comma{self.show_help=!self.show_help;}
        if copy_shortcut&&!self.batch {if let Some(item)=self.selected_item().cloned(){self.copy(ctx,&item,None,false);}return;}
        if new_shortcut && !self.batch {self.open_new();return;}
        if edit_shortcut && !self.batch {if let Some(id)=self.selected_item().map(|i|i.id.clone()){self.open_edit(&id);}return;}
        if self.batch {
            if esc{self.batch=false;self.batch_ids.clear();}
            return;
        }
        if self.view!=ViewMode::Normal{return;}
        if search_focus && esc {
            if !self.query.is_empty(){self.set_query(String::new());}else{ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));}
            return;
        }
        if self.menu_note.is_some()&&esc {self.menu_note=None;return;}
        if esc&&!typing{ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));return;}
        if typing&&!search_focus{return;}
        if !self.batch && !self.results.is_empty(){
            if down||right {if self.selected+1<self.results.len(){self.selected+=1;self.scroll_to_selected=true;}}
            else if up||left {self.selected=self.selected.saturating_sub(1);self.scroll_to_selected=true;}
            if enter&&!mods.shift&&!search_focus {if let Some(item)=self.selected_item().cloned(){self.copy(ctx,&item,None,true);}return;}
            if del_shortcut {let id=self.results[self.selected].id.clone();self.delete_confirm(vec![id]);return;}
        }
    }
    fn open_settings_menu(&mut self,ctx:&egui::Context,ui:&mut Ui){
        let mut theme_toggle=false;let mut open_settings=false;let mut open_help=false;let mut export_json=false;let mut export_sqlite=false;let mut import=false;let mut quit=false;
        ui.menu_button(RichText::new("⋯").size(20.0),|ui|{
            ui.set_min_width(210.0);
            if ui.button("打开数据目录").clicked(){let root=self.data_root.clone();if let Err(e)=std::fs::create_dir_all(&root){self.storage_warning=Some(e.to_string());}open_settings=true;let _=std::process::Command::new("explorer.exe").arg(&root).spawn();ui.close_menu();}
            if ui.button("导入 uTools / KuaiTie 备份…").clicked(){import=true;ui.close_menu();}
            ui.separator();
            if ui.button("导出 JSON 备份").clicked(){export_json=true;ui.close_menu();}
            if ui.button("导出 SQLite 查阅库").clicked(){export_sqlite=true;ui.close_menu();}
            ui.separator();
            if ui.button(if self.dark{"切换为浅色界面"}else{"切换为深色界面"}).clicked(){theme_toggle=true;ui.close_menu();}
            if ui.button("快捷键与粘贴设置").clicked(){open_settings=true;ui.close_menu();}
            if ui.button("使用说明  Ctrl+,").clicked(){open_help=true;ui.close_menu();}
            ui.separator();
            if ui.button("退出 KuaiTie").clicked(){quit=true;ui.close_menu();}
        });
        if theme_toggle{self.preferred_theme=Some(!self.dark);self.settings.dark=self.preferred_theme;}
        if open_help{self.show_help=true;}
        if import{let picked=rfd::FileDialog::new().add_filter("KuaiTie / uTools JSON 备份",&["json"]).set_title("选择备份 JSON").pick_file();if let Some(p)=picked{self.start_import(p);}}
        if export_json||export_sqlite{
            let dialog=rfd::FileDialog::new().set_title(if export_json{"导出 JSON 备份"}else{"导出 SQLite 快照"}).set_file_name(if export_json{format!("KuaiTie-{}.json",chrono::Local::now().format("%Y%m%d-%H%M%S"))}else{format!("KuaiTie-{}.sqlite",chrono::Local::now().format("%Y%m%d-%H%M%S"))});
            let picked=if export_json{dialog.add_filter("JSON",&["json"]).save_file()}else{dialog.add_filter("SQLite",&["sqlite"]).save_file()};
            if let Some(p)=picked{if let Some(e)=self.engine.as_ref(){let r=if export_json{e.export_json(&p)}else{e.export_sqlite(&p)};match r{Ok(())=>self.toast(ToastKind::Success,format!("已导出到 {}",p.display())),Err(e)=>self.error("导出失败",e)}}}
        }
        if quit{ctx.send_viewport_cmd(egui::ViewportCommand::Close);}
    }
    fn toolbar(&mut self,ctx:&egui::Context,ui:&mut Ui){
        let p=view::palette(self.dark);
        ui.horizontal_centered(|ui|{
            let search=ui.add_sized([(ui.available_width()-220.0).max(140.0),32.0],TextEdit::singleline(&mut self.query).id(egui::Id::new(SEARCH_ID)).hint_text("搜索正文、备注或代码  /  回车粘贴").margin(Margin::symmetric(14,6)).vertical_align(Align::Center));
            if self.focus_search{search.request_focus();self.focus_search=false;}
            if search.changed(){self.set_query(self.query.clone());}
            if search.lost_focus()&&ui.input(|i|i.key_pressed(Key::Enter)){self.commit_search(ctx);}
            ui.add_space(4.0);
            if view::chip(ui,if self.batch{"取消批量"}else{"批量"},if self.batch{p.selected}else{p.muted}).clicked(){self.batch=!self.batch;self.batch_ids.clear();self.menu_note=None;}
            if ui.add_enabled(self.batch,egui::Button::new(format!("删除 {}",self.batch_ids.len()))).clicked(){self.delete_confirm(self.batch_ids.iter().cloned().collect());}
            ui.separator();
            self.open_settings_menu(ctx,ui);
        });
    }
    fn sidebar(&mut self,ui:&mut Ui){
        let p=view::palette(self.dark);
        let total=self.items.len();
        let tagged:i64=self.tags.iter().map(|(_,n)|*n).sum();
        let untagged=(total as i64-tagged).max(0);
        ScrollArea::vertical().id_salt(TAG_SCROLL).auto_shrink([false,false]).show(ui,|ui|{
            ui.set_min_width(ui.available_width());
            if self.tag_row(ui,"全部",total as i64,self.mode==Mode::All,"▦"){self.set_mode(Mode::All,String::new());}
            if self.tag_row(ui,"无标签",untagged as usize,self.mode==Mode::Untagged,"◇"){self.set_mode(Mode::Untagged,String::new());}
            ui.add_space(7.0);ui.separator();ui.add_space(3.0);
            let tags=self.tags.clone();
            for (tag,count) in &tags{
                let selected=self.mode==Mode::Tag&&self.tag_code==tag.code;
                let text=if selected{format!("{}  {}",tag.name,count)}else{tag.name.clone()};
                let row=ui.add(egui::Button::new(RichText::new(text).size(13.0).color(if selected{p.on_accent}else{p.muted})).fill(if selected{p.accent}else{Color32::TRANSPARENT}).stroke(Stroke::NONE).corner_radius(CornerRadius::same(5)).min_size(Vec2::new(ui.available_width(),30.0)).wrap_mode(egui::TextWrapMode::Truncate));
                if row.clicked(){self.set_mode(Mode::Tag,tag.code.clone());}
                if row.secondary_clicked(){self.menu_tag=Some((tag.code.clone(),row.rect.right_top()));}
                let _=count;
            }
        });
    }
    fn tag_row(&mut self,ui:&mut Ui,name:&str,count:usize,selected:bool,icon:&str)->bool{
        let p=view::palette(self.dark);
        let row=ui.add(egui::Button::new(RichText::new(format!("{icon}  {name}  {count}")).size(13.5).color(if selected{p.on_accent}else{p.muted})).fill(if selected{p.accent}else{Color32::TRANSPARENT}).stroke(Stroke::NONE).corner_radius(CornerRadius::same(5)).min_size(Vec2::new(ui.available_width(),34.0)).wrap_mode(egui::TextWrapMode::Truncate));
        row.clicked()
    }
    fn normal_list(&mut self,ctx:&egui::Context,ui:&mut Ui){
        let p=view::palette(self.dark);
        let shown=((self.page*view::PAGE).min(self.results.len())) as f32;
        let row=if self.results.iter().take(shown as usize).any(|i|i.code_lang.is_empty()){206.0+10.0}else{154.0+10.0};
        let ids:Vec<String>=self.results.iter().take(shown as usize).map(|i|i.id.clone()).collect();
        let mut clicked=None;let mut double=None;let mut open_img=None;let mut toggled=None;
        let pinned=self.pinned_ids();let batch=self.batch;let selected=self.selected;
        let right_now=ui.input(|i|i.pointer.secondary_clicked());
        let pointer=ui.input(|i|i.pointer.interact_pos());
        let mut secondary_idx=None;
        let mut output=ScrollArea::vertical().id_salt(MAIN_SCROLL).auto_shrink([false,false]);
        if self.scroll_reset { output=output.vertical_scroll_offset(0.0); }
        let output=output.show_viewport(ui,|ui,viewport|{
            ui.set_height(ids.len() as f32*(row+10.0));
            let min_idx=(viewport.min.y/(row+10.0)).floor().max(0.0) as usize;
            let max_idx=((viewport.max.y/(row+10.0)).ceil() as usize+1).min(ids.len());
            let range=min_idx..max_idx;
            let base_y=ui.max_rect().top();
            let mut placed=ui.new_child(egui::UiBuilder::new().max_rect(egui::Rect::from_min_max(egui::pos2(ui.max_rect().left(),base_y),egui::pos2(ui.max_rect().right(),base_y+ids.len() as f32*(row+10.0)))));
            placed.spacing_mut().item_spacing.y=10.0;
            let ui=&mut placed;
            if range.start>0 { ui.add_space(range.start as f32*(row+10.0)); }
            ui.spacing_mut().item_spacing.y=10.0;
            for idx in range{
                let Some(item)=self.items.iter().find(|i|i.id==ids[idx]) else{continue;};
                let is_selected=idx==selected;
                let before_y=ui.cursor().top();
                let resp=view::note_card(ui,item,view::CardState{selected:is_selected,pinned:pinned.contains(&item.id),batch,checked:self.batch_ids.contains(&item.id),palette:p,_marker:std::marker::PhantomData},&self.textures,&mut self.code_cache);
                if resp.clicked{clicked=Some(idx);}
                if resp.double_clicked{double=Some(idx);}
                if resp.toggled{toggled=Some(item.id.clone());}
                if resp.open_image{open_img=Some(item.clone());}
                if right_now && pointer.is_some_and(|pt|pt.y>=before_y && pt.y<before_y+row){secondary_idx=Some(idx);}
            }
        });
        self.scroll_reset=false;
        if self.scroll_to_selected { let y=selected as f32*(row+10.0); let view=output.inner_rect; let offset=if y<view.top(){y-view.top()}else if y+row>view.bottom(){y+row-view.bottom()}else{0.0}; if offset!=0.0 { let mut st=output.state.clone(); st.offset.y=(st.offset.y+offset).max(0.0); ctx.data_mut(|d|d.insert_temp(egui::Id::new(MAIN_SCROLL),st)); } self.scroll_to_selected=false; }
        if let Some(idx)=secondary_idx { self.selected=idx; if let Some(id)=ids.get(idx){ self.menu_note=Some((id.clone(),pointer.unwrap_or(egui::pos2(120.0,120.0)))); } }
        if let Some(idx)=clicked{self.selected=idx;self.scroll_to_selected=false;}
        if let Some(idx)=double{if !self.batch{if let Some(item)=self.results.get(idx).cloned(){self.selected=idx;self.copy(ctx,&item,None,true);}}}
        if self.batch { let toggle=toggled.or_else(||clicked.map(|idx|ids[idx].clone())); if let Some(id)=toggle { if !self.batch_ids.remove(&id){self.batch_ids.insert(id);} } }
        if let Some(item)=open_img{if let Some(e)=self.engine.as_ref(){if let Ok(bytes)=e.attachment_bytes(&item.image_digest){let ext=if item.image_mime=="image/png"{"png"}else{"jpg"};let target=self.data_root.join("preview").join(format!("{}.{ext}",item.image_digest));if std::fs::create_dir_all(target.parent().unwrap()).is_ok()&&std::fs::write(&target,&bytes).is_ok(){let _=std::process::Command::new("explorer.exe").arg(&target).spawn();}}}}
        // Cards are virtualized; the footer shows the count and supports paging.
        ui.horizontal(|ui|{
            ui.label(RichText::new(format!("{} / {} 条",shown as usize,self.results.len())).size(12.0).color(p.muted));
            if shown<self.results.len() as f32&&ui.button("加载更多").clicked(){self.page+=1;}
        });
    }
    fn batch_list(&mut self,ui:&mut Ui){
        let p=view::palette(self.dark);
        let total=self.results.len();let selected=self.batch_ids.len();let all=total>0&&selected==total;
        let mut checked=all;
        if ui.checkbox(&mut checked,format!("全选  ·  已选 {selected} 条")).changed(){self.batch_ids.clear();if checked{self.batch_ids.extend(self.results.iter().map(|i|i.id.clone()));}}
        ui.separator();
        ScrollArea::vertical().id_salt(MAIN_SCROLL).auto_shrink([false,false]).show(ui,|ui|{
            let rows=self.results.clone();
            for (idx,item) in rows.iter().enumerate(){
                let mut on=self.batch_ids.contains(&item.id);
                let title=if item.kind=="image"{if item.remark.is_empty(){"（无备注图片）".to_string()}else{item.remark.clone()}}else{normalize_capture(&item.content.chars().take(180).collect::<String>())};
                Frame::new().fill(p.card).corner_radius(CornerRadius::same(6)).inner_margin(Margin::same(9)).show(ui,|ui|{
                    ui.horizontal(|ui|{
                        if ui.checkbox(&mut on,"").changed(){if on{self.batch_ids.insert(item.id.clone());}else{self.batch_ids.remove(&item.id);}}
                        ui.vertical(|ui|{ui.label(RichText::new(view::truncate_chars(&title.replace('\n',"  "),95)).size(13.5));if !item.remark.is_empty()&&item.kind=="text"{ui.label(RichText::new(&item.remark).size(12.0).color(p.muted));}});
                    });
                });
                ui.add_space(6.0);
            }
        });
    }
    fn right_rail(&mut self,ctx:&egui::Context,ui:&mut Ui){
        let p=view::palette(self.dark);
        let has=!self.results.is_empty()&&self.view==ViewMode::Normal;
        ui.with_layout(Layout::top_down(Align::Center),|ui|{
            let send=ui.add_enabled(has,egui::Button::new(RichText::new("➤").size(19.0).color(p.on_accent)).fill(p.accent).corner_radius(CornerRadius::same(22)).min_size(Vec2::splat(44.0))).on_hover_text("执行粘贴（双击记录 / Enter）");
            if send.clicked(){if let Some(item)=self.selected_item().cloned(){self.copy(ctx,&item,None,true);}}
            ui.add_space(12.0);
            let copy=ui.add_enabled(has,egui::Button::new(RichText::new("⧉").size(21.0).color(p.text)).fill(p.card).corner_radius(CornerRadius::same(20)).min_size(Vec2::splat(40.0))).on_hover_text("复制内容（Ctrl+C）");
            if copy.clicked(){if let Some(item)=self.selected_item().cloned(){self.copy(ctx,&item,None,false);}}
            ui.with_layout(Layout::bottom_up(Align::Center),|ui|{
                ui.add_space(6.0);
                if ui.add(egui::Button::new(RichText::new("✎").size(17.0)).fill(p.card).corner_radius(CornerRadius::same(20)).min_size(Vec2::splat(40.0))).on_hover_text("编辑记录（Ctrl+E）").clicked(){if let Some(id)=self.selected_item().map(|i|i.id.clone()){self.open_edit(&id);}}
                ui.add_space(12.0);
                if ui.add_enabled(has,egui::Button::new(RichText::new("🗑").size(17.0)).fill(p.card).corner_radius(CornerRadius::same(20)).min_size(Vec2::splat(40.0))).on_hover_text("删除记录（Delete）").clicked(){if let Some(id)=self.selected_item().map(|i|i.id.clone()){self.delete_confirm(vec![id]);}}
                ui.add_space(12.0);
                if ui.add_enabled(self.mode==Mode::Tag,egui::Button::new(RichText::new("📌").size(16.0)).fill(p.card).corner_radius(CornerRadius::same(20)).min_size(Vec2::splat(40.0))).on_hover_text("置顶当前标签下的选中记录").clicked(){if let Some(id)=self.selected_item().map(|i|i.id.clone()){self.pin(&id);}}
                ui.add_space(20.0);
                if ui.add(egui::Button::new(RichText::new("＋").size(23.0).color(p.on_accent)).fill(p.accent).corner_radius(CornerRadius::same(22)).min_size(Vec2::splat(44.0))).on_hover_text("新增记录（Ctrl+N）").clicked(){self.open_new();}
            });
        });
    }
    fn main_view(&mut self,ctx:&egui::Context,ui:&mut Ui){
        let p=view::palette(self.dark);
        match self.view{
            ViewMode::Normal=>{
                if self.items.is_empty(){
                    ui.vertical_centered(|ui|{ui.add_space(80.0);ui.label(RichText::new("把常用的文字、代码和图片，留在手边。").size(26.0).strong());ui.add_space(8.0);ui.label(RichText::new("KuaiTie 是独立的原生快贴应用，数据只保存在你的电脑上。").size(14.0).color(p.muted));ui.add_space(26.0);
                        ui.horizontal(|ui|{ui.add_space((ui.available_width()-280.0).max(0.0)/2.0);if ui.add(egui::Button::new(RichText::new(" 导入现有备份 ").size(15.0)).fill(p.accent).corner_radius(CornerRadius::same(8))).clicked(){let picked=rfd::FileDialog::new().add_filter("KuaiTie / uTools JSON 备份",&["json"]).set_title("选择备份 JSON").pick_file();if let Some(path)=picked{self.do_import(path);}}if ui.button("先新建一条记录").clicked(){self.open_new();}});
                        ui.add_space(14.0);if let Some(report)=&self.import_report{ui.label(RichText::new(report).color(p.muted));}
                    });
                }else if self.results.is_empty(){
                    ui.vertical_centered(|ui|{ui.add_space(110.0);ui.label(RichText::new(if self.query.is_empty(){"Enter 粘贴 · Ctrl+C 仅复制 · Ctrl+E 编辑 · Ctrl+N 新增".to_string()}else{format!("匹配 {} 条 · Esc 清除搜索",self.results.len())}).size(11.0).color(p.muted)).on_hover_text("本地 SQLite 存储 · 独立于 uTools");
                    if ui.add(egui::Button::new(RichText::new("本地资料库  ›").size(11.5).color(p.muted)).frame(false)).on_hover_text("数据完整性检查与回收信息").clicked(){self.view=if self.view==ViewMode::Trash{ViewMode::Normal}else{ViewMode::Trash};self.scroll_reset=true;}
                    ui.add_space(2.0);
                    if ui.add(egui::Button::new(RichText::new(format!("{}  {}",if self.settings.auto_paste{"粘贴模式"}else{"仅复制模式"},if self.hotkey_saved{"●"}else{"!"})).size(11.5).color(p.muted)).frame(false)).on_hover_text("点击打开粘贴与全局热键设置").clicked(){self.show_help=true;}
                });
            });
            egui::SidePanel::right("kuaite-actions").exact_width(70.0).frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8,16))).show_inside(ui,|ui|self.right_rail(ctx,ui));
            egui::TopBottomPanel::bottom("kuaite-status").frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(14,5))).show_inside(ui,|ui|{
                ui.horizontal(|ui|{let context=match self.mode{Mode::All=>"全部".to_string(),Mode::Untagged=>"无标签".to_string(),Mode::Tag=>format!("标签 · {}",self.tag_label(&self.tag_code))};ui.label(RichText::new(context).size(11.5).color(p.muted));ui.with_layout(Layout::right_to_left(Align::Center),|ui|{ui.label(RichText::new(if self.query.is_empty(){"Enter 粘贴 · Ctrl+C 仅复制 · Ctrl+E 编辑 · Ctrl+N 新增".to_string()}else{format!("匹配 {} 条 · Esc 清除搜索",self.results.len())}).size(11.0).color(p.muted));});});
            });
            egui::CentralPanel::default().frame(Frame::new().fill(p.bg).inner_margin(Margin::symmetric(8,8))).show_inside(ui,|ui|{
                if let Some(err)=&self.startup_error{view::status_banner(ui,"无法打开本地资料库",&format!("{err}。原始文件没有被修改。请检查目录权限或使用其他数据目录。"),p);}
                else if self.batch{self.batch_list(ui);}
                else{self.main_view(ctx,ui);}
            });
        });
        self.tag_menus(ctx);
        self.dialogs(ctx);
        self.overlays(ctx);
    }
    fn on_exit(&mut self,_gl:Option<&eframe::glow::Context>){
        self.save_settings();
    }
}
