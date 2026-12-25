//! Safety contract for all exported calls is in include/insights.h.
//! Single writer, live opaque handle, borrowed NUL-terminated UTF-8 strings.
use crate::Recorder;
use std::ffi::{CStr, c_char, c_void};

pub type MarkerHook = extern "C" fn(*mut c_void, bool, u64, *const c_char);
pub struct Handle {
    recorder: Recorder,
    hook: Option<MarkerHook>,
    user: *mut c_void,
}

#[unsafe(no_mangle)]
pub extern "C" fn insights_create(frames: usize) -> *mut Handle {
    Box::into_raw(Box::new(Handle {
        recorder: Recorder::new(frames),
        hook: None,
        user: std::ptr::null_mut(),
    }))
}
#[unsafe(no_mangle)]
pub unsafe extern "C" fn insights_destroy(handle: *mut Handle) {
    if !handle.is_null() {
        // SAFETY: the caller transfers ownership exactly once.
        drop(unsafe { Box::from_raw(handle) });
    }
}
macro_rules! api{
    ($name:ident($h:ident $(,$arg:ident:$ty:ty)*)$body:block)=>{
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(handle:*mut Handle,$($arg:$ty),*)->bool{
            // SAFETY: the handle is exclusively borrowed for this call.
            let Some($h)=(unsafe{handle.as_mut()}) else{return false};
            $body
        }
    }
}
macro_rules! string {
    ($s:ident) => {{
        if $s.is_null() {
            return false;
        }
        // SAFETY: caller owns a NUL-terminated string valid through return.
        let Ok(text) = (unsafe { CStr::from_ptr($s) }).to_str() else {
            return false;
        };
        text
    }};
}
api!(insights_set_marker_hook(h,hook:Option<MarkerHook>,user:*mut c_void){
    if !h.recorder.stack.is_empty(){return false;}
    h.hook=hook;
    h.user=user;
    true
});
api!(insights_frame_begin(h,id:u64,time:u64){h.recorder.begin_frame(id,time)});
api!(insights_frame_end(h,time:u64){h.recorder.end_frame(time)});
api!(insights_pass_begin(h,id:u64,name:*const c_char,time:u64){
    if !h.recorder.begin_pass(id,string!(name),time){return false;}
    if let Some(hook)=h.hook{hook(h.user,true,id,name);}
    true
});
api!(insights_pass_end(h,time:u64){
    let Some(id)=h.recorder.stack.last().map(|v|v.id) else{return false};
    if !h.recorder.end_pass(time){return false;}
    if let Some(hook)=h.hook{hook(h.user,false,id,std::ptr::null());}
    true
});
api!(insights_submit(h,id:u64,start:u64,end:u64){h.recorder.submit(id,start,end)});
api!(insights_gpu_zone(h,frame:u64,queue:*const c_char,id:u64,name:*const c_char,submit:u64,start:u64,end:u64){
    h.recorder.gpu_zone(frame,string!(queue),(id,string!(name)),submit,start,end)
});
api!(insights_counter(h,name:*const c_char,unit:*const c_char,time:u64,value:f64){h.recorder.counter(string!(name),string!(unit),time,value)});
api!(insights_checkpoint(h,name:*const c_char,time:u64){h.recorder.checkpoint(string!(name),time)});
api!(insights_resource(h,id:u64,bytes:u64,created:bool,time:u64){h.recorder.resource(id,bytes,created,time)});
api!(insights_arm(h,budget:u64,post:usize){h.recorder.arm(budget,post)});
api!(insights_trigger(h,post:usize){h.recorder.trigger(post)});
api!(insights_frozen(h){h.recorder.frozen()});
api!(insights_resume(h){h.recorder.resume();true});
api!(insights_save(h,path:*const c_char){h.recorder.save(string!(path)).is_ok()});
