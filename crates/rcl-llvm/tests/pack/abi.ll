; The functions and the operations of the runtime, interface 1. Written by
; `cargo xtask pack` from rt.bc.
declare void @rcl_abi_1()
declare void @rcl_eq(ptr, ptr, ptr)
declare ptr @rcl_frame_get(ptr, i64, i64)
declare i32 @rcl_int_add(ptr, i32, ptr, ptr, ptr)
declare void @rcl_list_concat(ptr, i64, ptr)
declare void @rcl_list_new(ptr, i64, ptr)
declare i32 @rcl_map_new(ptr, ptr, ptr, i64, ptr)
declare void @rcl_ne(ptr, ptr, ptr)
declare void @rcl_not(ptr, ptr)
declare void @rcl_rec_get(ptr, i64, ptr)
declare i32 @rcl_run(i32, ptr, ptr)
declare i32 @rcl_str_build(ptr, i32, ptr, i64, ptr)
declare void @rcl_str_concat(ptr, ptr, ptr)
declare void @rcl_v_bool(i32, ptr)
declare void @rcl_v_copy(ptr, ptr)
declare void @rcl_v_drop(ptr)
declare void @rcl_v_int(i64, ptr)
declare void @rcl_v_null(ptr)
declare void @rcl_v_str(ptr, i64, ptr)
declare i32 @rcl_v_truth(ptr)
@rcl_op_exec = external constant <{ ptr, ptr }>
@rcl_op_message = external constant <{ ptr, ptr }>
