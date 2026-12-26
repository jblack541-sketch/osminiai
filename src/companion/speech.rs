use crate::activity::ActivityEvent;

fn clean(text:&str)->String{
 let mut line=text.split(|c:char| c.is_control()||c.is_whitespace()).filter(|s|!s.is_empty()).collect::<Vec<_>>().join(" ");
 if let Some((end,_))=line.char_indices().nth(90){
 line.truncate(end);
 for _ in 0..3 {line.pop();}
 line.push_str("...");
 }
 line
}

pub fn summarize_activity(recent:&[ActivityEvent],ai_summary:Option<&str>,approval:Option<&str>,working:bool,_port:u16)->String{
 for text in [approval,ai_summary].into_iter().flatten(){
 let line=clean(text);
 if !line.is_empty(){return line}
 }
 if let Some(e)=recent.last(){
 let msg=e.message.as_str();
 let path=e.detail["path"].as_str().unwrap_or_else(||msg.strip_prefix("Wrote ").or_else(||msg.strip_prefix("Read ")).or_else(||msg.strip_prefix("Updated ")).unwrap_or(msg));
 let text=match e.kind.as_str(){
 "vfs_write"|"file_write"=>format!("Writing {path}"),
 "vfs_read"|"file_read"=>format!("Reading {path}"),
 "vfs" if msg.starts_with("Wrote ")||msg.starts_with("Updated ")=>format!("Writing {path}"),
 "vfs" if msg.starts_with("Read ")=>format!("Reading {path}"),
 "snapshot" if msg.starts_with("Restored ")=>"Restoring a snapshot".into(),
 "snapshot"|"snapshot_create"=>"Saving a restore point".into(),
 "adapter" if e.detail["tool"]=="headless_browser_screenshot"=>"Taking a screenshot".into(),
 "browser"|"screenshot"|"headless_browser_screenshot"=>"Taking a screenshot".into(),
 "skill" if msg.starts_with("Started skill ")=>msg.replacen("Started","Running",1),
 "skill_run"=>format!("Running skill {}",msg.strip_prefix("Ran skill ").unwrap_or(msg)),
 "kernel" if msg=="OSminiAI is ready"=> if working {"Working on your request"} else {"Ready when you are"}.into(),
 _=>msg.into()
 };
 let line=clean(&text);
 if !line.is_empty(){return line}
 }
 if working {"Working on your request"}else{"Ready when you are"}.into()
}

pub(super) fn speaking(enabled:bool,working:bool,age_ms:Option<u128>)->bool{
 enabled && (working || age_ms.is_some_and(|age|age<2500))
}

#[cfg(test)]
mod tests{
 use super::*;
 #[test]
 fn summaries(){
 let log=crate::activity::ActivityLog::new();
 let summary=|ai,approval|summarize_activity(&log.recent(10),ai,approval,false,7777);
 assert_eq!(summary(None,None),"Ready when you are");
 for (kind,msg,want) in [("vfs","Wrote notes.txt","Writing notes.txt"),("vfs_read","Read a","Reading a"),("snapshot","Saved snapshot","Saving a restore point"),("skill","Started skill 'demo'","Running skill 'demo'"),("browser","shot","Taking a screenshot"),("other","foo\nbar","foo bar")]{
 log.record(kind,None,msg,serde_json::Value::Null);
 assert_eq!(summary(Some(" "),None),want);
 }
 assert_eq!(summary(Some("a\n\t b"),None),"a b");
 assert_eq!(summary(Some("ai"),Some("Approve? X")),"Approve? X");
 log.record("kernel",None,"OSminiAI is ready",serde_json::Value::Null);
 assert_eq!(summary(None,None),"Ready when you are");
 assert_eq!(clean(&"é".repeat(99)).chars().count(),90);
 }
 #[test]
 fn timing(){
 assert!(speaking(true,true,None));
 assert!(speaking(true,false,Some(2499)));
 assert!(!speaking(true,false,Some(2500)));
 assert!(!speaking(false,true,Some(0)));
 }
}
