use osminiai::companion::{encode_png, CompanionStatus, FrameRenderer};
use std::{env,fs,path::PathBuf};

fn main()->Result<(),Box<dyn std::error::Error>>{
 let dir=PathBuf::from(env::args_os().nth(1).ok_or("provide an output directory")?);
 fs::create_dir_all(&dir)?;
 let mut renderer=FrameRenderer::load()?;
 let mut status=CompanionStatus::idle(7777);
 let mut save=|name:&str,dt,status:&CompanionStatus|->Result<(),Box<dyn std::error::Error>>{
 let frame=renderer.render(dt,status,true,false);
 fs::write(dir.join(format!("{name}.png")),encode_png(&frame)?)?;
 Ok(())
 };
 status.talking_summary=false;
 save("off",0.,&status)?;
 status.talking_summary=true;
 status.bubble_text=status.speech_text.clone();
 save("idle",0.,&status)?;
 status.talking=true;
 status.speech_text="Reading your notes and saving a restore point".into();
 status.bubble_text=status.speech_text.clone();
 for name in ["closed","half","speaking","closing"]{
 save(name,if name=="closed"{0.035}else{1./12.},&status)?;
 }
 Ok(())
}
