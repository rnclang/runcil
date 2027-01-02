target datalayout = "e-m:o-p270:32:32-p271:32:32-p272:64:64-i64:64-i128:128-n32:64-S128-Fn32"
target triple = "arm64-apple-macosx11.0.0"

; The functions and the data symbols of the runtime, interface 1. Written by `cargo xtask pack` from rt.bc.
declare void @rcl_abi_1()
declare i32 @rcl_any_field(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_any_index(ptr, i32, ptr, ptr, ptr)
declare void @rcl_block_build(ptr, i64, ptr, i64, ptr)
declare i32 @rcl_collect(ptr, i32, ptr, ptr, ptr, ptr, ptr, ptr)
declare i32 @rcl_datetime_add(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_datetime_diff(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_datetime_sub(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_duration_add(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_duration_div(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_duration_mul(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_duration_neg(ptr, i32, ptr, ptr)
declare i32 @rcl_duration_ratio(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_duration_sub(ptr, i32, ptr, ptr, ptr)
declare void @rcl_eq(ptr, ptr, ptr)
declare i32 @rcl_float_add(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_float_div(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_float_mul(ptr, i32, ptr, ptr, ptr)
declare void @rcl_float_neg(ptr, ptr)
declare i32 @rcl_float_sub(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_fn_at(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_base64_decode(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_base64_encode(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_bind(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_ceil(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_chunk(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_concat(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_contains(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_convert(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_drop(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_endsWith(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_escape_html(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_escape_url(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_escape_xml(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_expose(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_first(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_flatten(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_floor(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_hex_decode(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_hex_encode(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_join(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_json(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_json_decode(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_keys(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_last(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_len(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_lines(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_lower(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_max(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_merge(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_min(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_omit(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_parse(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_pick(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_quote_rcl(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_quote_sh(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_escape(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_find(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_findAll(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_matches(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_replace(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_regex_split(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_replace(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_reverse(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_round(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_sha256(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_sort(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_sortBy(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_split(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_startsWith(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_take(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_trim(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_unique(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_upper(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_values(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_version_eq(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_version_ge(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_version_gt(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_version_le(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_version_lt(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_yaml(ptr, i32, ptr, ptr, i64, ptr)
declare i32 @rcl_fn_yaml_decode(ptr, i32, ptr, ptr, i64, ptr)
declare void @rcl_frame_arg(ptr, i64, i64, ptr)
declare ptr @rcl_frame_get(ptr, i64, i64)
declare void @rcl_ge(ptr, ptr, ptr)
declare void @rcl_gt(ptr, ptr, ptr)
declare void @rcl_in_list(ptr, ptr, ptr)
declare void @rcl_in_map(ptr, ptr, ptr)
declare i32 @rcl_int_add(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_int_div(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_int_mul(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_int_neg(ptr, i32, ptr, ptr)
declare i32 @rcl_int_rem(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_int_sub(ptr, i32, ptr, ptr, ptr)
declare void @rcl_is_missing(ptr, ptr)
declare void @rcl_is_null(ptr, ptr)
declare void @rcl_is_type(ptr, ptr, ptr)
declare void @rcl_le(ptr, ptr, ptr)
declare void @rcl_library_cancel(ptr)
declare ptr @rcl_library_create(ptr, ptr, ptr)
declare void @rcl_library_describe(ptr, ptr, ptr, ptr)
declare void @rcl_library_destroy(ptr)
declare void @rcl_library_hosts(ptr)
declare i32 @rcl_library_perform(ptr)
declare void @rcl_library_result(ptr, ptr)
declare void @rcl_list_concat(ptr, i64, ptr)
declare i32 @rcl_list_index(ptr, i32, ptr, ptr, ptr)
declare void @rcl_list_new(ptr, i64, ptr)
declare void @rcl_lt(ptr, ptr, ptr)
declare void @rcl_map_index(ptr, ptr, ptr)
declare i32 @rcl_map_new(ptr, ptr, ptr, i64, ptr)
declare i32 @rcl_match(ptr, i32, ptr, ptr, ptr, i64, ptr, ptr, i64, ptr, ptr)
declare void @rcl_narrow(ptr, ptr, ptr)
declare void @rcl_ne(ptr, ptr, ptr)
declare void @rcl_not(ptr, ptr)
declare i32 @rcl_one_line(ptr, i32, ptr, ptr)
declare void @rcl_rec_get(ptr, i64, ptr)
declare void @rcl_rec_new(ptr, ptr, ptr)
declare i32 @rcl_render(ptr, i32, ptr, ptr, ptr)
declare i32 @rcl_run(i32, ptr, ptr)
declare i32 @rcl_run_case(i32, ptr, ptr, i64, ptr)
declare i32 @rcl_run_inventory(i32, ptr, ptr)
declare void @rcl_run_record(ptr, ptr)
declare i32 @rcl_run_tests(ptr, i64, ptr, i64)
declare i32 @rcl_str_build(ptr, i32, ptr, i64, ptr)
declare void @rcl_str_concat(ptr, ptr, ptr)
declare void @rcl_v_bool(i32, ptr)
declare void @rcl_v_bytes(ptr, i64, ptr)
declare void @rcl_v_copy(ptr, ptr)
declare void @rcl_v_datetime(i64, i32, ptr)
declare void @rcl_v_drop(ptr)
declare void @rcl_v_duration(i64, ptr)
declare void @rcl_v_float(i64, ptr)
declare void @rcl_v_int(i64, ptr)
declare i32 @rcl_v_known(ptr, ptr, i32)
declare void @rcl_v_null(ptr)
declare void @rcl_v_str(ptr, i64, ptr)
declare i32 @rcl_v_truth(ptr)
declare void @rcl_v_unknown(ptr)
@rcl_op_directory = external constant <{ ptr, ptr }>
@rcl_op_exec = external constant <{ ptr, ptr }>
@rcl_op_fail = external constant <{ ptr, ptr }>
@rcl_op_file = external constant <{ ptr, ptr }>
@rcl_op_fs_bytes = external constant <{ ptr, ptr }>
@rcl_op_fs_list = external constant <{ ptr, ptr }>
@rcl_op_fs_read = external constant <{ ptr, ptr }>
@rcl_op_fs_stat = external constant <{ ptr, ptr }>
@rcl_op_fs_stream = external constant <{ ptr, ptr }>
@rcl_op_http_check = external constant <{ ptr, ptr }>
@rcl_op_http_delete = external constant <{ ptr, ptr }>
@rcl_op_http_get = external constant <{ ptr, ptr }>
@rcl_op_http_patch = external constant <{ ptr, ptr }>
@rcl_op_http_post = external constant <{ ptr, ptr }>
@rcl_op_http_put = external constant <{ ptr, ptr }>
@rcl_op_link = external constant <{ ptr, ptr }>
@rcl_op_message = external constant <{ ptr, ptr }>
@rcl_op_net_check = external constant <{ ptr, ptr }>
@rcl_op_net_download = external constant <{ ptr, ptr }>
@rcl_op_net_upload = external constant <{ ptr, ptr }>
@rcl_op_probe = external constant <{ ptr, ptr }>
@rcl_op_prompt = external constant <{ ptr, ptr }>
@rcl_op_prompt_secret = external constant <{ ptr, ptr }>
@rcl_op_random_string = external constant <{ ptr, ptr }>
@rcl_op_reboot = external constant <{ ptr, ptr }>
@rcl_op_sleep = external constant <{ ptr, ptr }>
@rcl_selection = external constant <{ ptr, ptr }>
@rcl_session_local = external constant <{ ptr, ptr }>
@rcl_session_ssh = external constant <{ ptr, ptr }>
@rcl_session_sudo = external constant <{ ptr, ptr }>
; The layout that this module is made for: the SHA-256 of abi.json. Only a pack with the same layout defines the symbol.
@rcl_layout_9d4e5ca1c4d26bd05adacdd55282ac0d0ab7a6dab243bc29f487b13fd568963c = external hidden constant i8
@rcl_layout = internal constant ptr @rcl_layout_9d4e5ca1c4d26bd05adacdd55282ac0d0ab7a6dab243bc29f487b13fd568963c
@llvm.used = appending global [1 x ptr] [ptr @rcl_layout], section "llvm.metadata"

@s.0 = private unnamed_addr constant [2 x i8] c"xs"
@s.1 = private unnamed_addr constant [9 x i8] c"list[int]"
@s.2 = private unnamed_addr constant [1 x i8] c"k"
@s.3 = private unnamed_addr constant [8 x i8] c"main.rcl"
@s.4 = private unnamed_addr constant [12 x i8] c"runcil 0.1.0"

@type.0 = private unnamed_addr constant { i64, ptr, ptr, ptr } { i64 3, ptr null, ptr null, ptr null }
@type.1 = private unnamed_addr constant { i64, ptr, ptr, ptr } { i64 9, ptr @type.0, ptr null, ptr null }
@params = private unnamed_addr constant [1 x { ptr, i64, ptr, i64, ptr, ptr, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64 }] [
  { ptr, i64, ptr, i64, ptr, ptr, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64 } { ptr @s.0, i64 2, ptr @s.0, i64 2, ptr @type.1, ptr @s.1, i64 9, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0 }
]
@steps.2 = private unnamed_addr constant [2 x { i64, i64, i64, i64, i64, i64, i64, i64, ptr, i64, i64, i64, i64, i64 }] [
  { i64, i64, i64, i64, i64, i64, i64, i64, ptr, i64, i64, i64, i64, i64 } { i64 0, i64 0, i64 0, i64 1, i64 0, i64 0, i64 0, i64 0, ptr @e.0, i64 0, i64 0, i64 0, i64 0, i64 0 },
  { i64, i64, i64, i64, i64, i64, i64, i64, ptr, i64, i64, i64, i64, i64 } { i64 0, i64 0, i64 1, i64 2, i64 0, i64 0, i64 0, i64 0, ptr @e.1, i64 0, i64 0, i64 0, i64 0, i64 0 }
]
@positions = private unnamed_addr constant [5 x { ptr, i64, i64, i64 }] [
  { ptr, i64, i64, i64 } { ptr @s.3, i64 8, i64 3, i64 5 },
  { ptr, i64, i64, i64 } { ptr @s.3, i64 8, i64 4, i64 5 },
  { ptr, i64, i64, i64 } { ptr @s.3, i64 8, i64 7, i64 14 },
  { ptr, i64, i64, i64 } { ptr @s.3, i64 8, i64 8, i64 17 },
  { ptr, i64, i64, i64 } { ptr @s.3, i64 8, i64 4, i64 13 }
]
@digest.0 = private unnamed_addr constant [32 x i8] c"\6a\8a\30\57\bd\b9\34\21\04\4d\b8\68\5d\9d\c2\91\3c\81\f5\a1\de\a8\ca\90\2f\89\d2\de\20\ac\51\bc"
@sources = private unnamed_addr constant [1 x { ptr, i64, ptr }] [
  { ptr, i64, ptr } { ptr @s.3, i64 8, ptr @digest.0 }
]
@program = private unnamed_addr constant { ptr, i64, ptr, i64, i64, ptr, i64, ptr, ptr, i64, i64, i64, ptr, i64, ptr, i64, i64, i64, i64, i64, i64, i64, ptr, i64 } { ptr @positions, i64 5, ptr @params, i64 1, i64 3, ptr @steps.2, i64 2, ptr @e.5, ptr null, i64 0, i64 0, i64 0, ptr @s.3, i64 8, ptr @sources, i64 1, i64 0, i64 0, i64 0, i64 0, i64 0, i64 0, ptr @s.4, i64 12 }

define internal i32 @e.0(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  call void @rcl_v_int(i64 2, ptr %out)
  br label %exit
exit:
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define internal i32 @e.1(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  %t = alloca [1 x [2 x i64]], align 8
  store [1 x [2 x i64]] zeroinitializer, ptr %t, align 8
  %p.1 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  %v.2 = call ptr @rcl_frame_get(ptr %frame, i64 0, i64 0)
  call void @rcl_v_copy(ptr %v.2, ptr %p.1)
  %v.3 = call i32 @rcl_v_known(ptr %ctx, ptr %p.1, i32 1)
  %ok.4 = icmp eq i32 %v.3, 0
  br i1 %ok.4, label %next.6, label %fail.5
fail.5:
  store i32 %v.3, ptr %status, align 4
  br label %exit
next.6:
  %v.7 = call i32 @rcl_collect(ptr %ctx, i32 4, ptr %frame, ptr %p.1, ptr @e.2, ptr @e.3, ptr @e.4, ptr %out)
  %ok.8 = icmp eq i32 %v.7, 0
  br i1 %ok.8, label %next.10, label %fail.9
fail.9:
  store i32 %v.7, ptr %status, align 4
  br label %exit
next.10:
  br label %exit
exit:
  %d.0 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  call void @rcl_v_drop(ptr %d.0)
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define internal i32 @e.2(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  %t = alloca [2 x [2 x i64]], align 8
  store [2 x [2 x i64]] zeroinitializer, ptr %t, align 8
  %p.1 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  %v.2 = call ptr @rcl_frame_get(ptr %frame, i64 0, i64 1)
  call void @rcl_v_copy(ptr %v.2, ptr %p.1)
  %v.3 = call i32 @rcl_v_known(ptr %ctx, ptr %p.1, i32 1)
  %ok.4 = icmp eq i32 %v.3, 0
  br i1 %ok.4, label %next.6, label %fail.5
fail.5:
  store i32 %v.3, ptr %status, align 4
  br label %exit
next.6:
  %p.7 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  call void @rcl_v_int(i64 0, ptr %p.7)
  call void @rcl_ne(ptr %p.1, ptr %p.7, ptr %out)
  br label %exit
exit:
  %d.0 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  call void @rcl_v_drop(ptr %d.0)
  %d.1 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  call void @rcl_v_drop(ptr %d.1)
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define internal i32 @e.3(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  %t = alloca [2 x [2 x i64]], align 8
  store [2 x [2 x i64]] zeroinitializer, ptr %t, align 8
  %p.1 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  %p.2 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  call void @rcl_v_str(ptr @s.2, i64 1, ptr %p.1)
  %v.3 = call ptr @rcl_frame_get(ptr %frame, i64 0, i64 0)
  call void @rcl_v_copy(ptr %v.3, ptr %p.2)
  %v.4 = call i32 @rcl_v_known(ptr %ctx, ptr %p.2, i32 1)
  %ok.5 = icmp eq i32 %v.4, 0
  br i1 %ok.5, label %next.7, label %fail.6
fail.6:
  store i32 %v.4, ptr %status, align 4
  br label %exit
next.7:
  %v.8 = call i32 @rcl_str_build(ptr %ctx, i32 2, ptr %p.1, i64 2, ptr %out)
  %ok.9 = icmp eq i32 %v.8, 0
  br i1 %ok.9, label %next.11, label %fail.10
fail.10:
  store i32 %v.8, ptr %status, align 4
  br label %exit
next.11:
  br label %exit
exit:
  %d.0 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  call void @rcl_v_drop(ptr %d.0)
  %d.1 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  call void @rcl_v_drop(ptr %d.1)
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define internal i32 @e.4(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  %t = alloca [2 x [2 x i64]], align 8
  store [2 x [2 x i64]] zeroinitializer, ptr %t, align 8
  %p.1 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  %v.2 = call ptr @rcl_frame_get(ptr %frame, i64 0, i64 1)
  call void @rcl_v_copy(ptr %v.2, ptr %p.1)
  %v.3 = call i32 @rcl_v_known(ptr %ctx, ptr %p.1, i32 1)
  %ok.4 = icmp eq i32 %v.3, 0
  br i1 %ok.4, label %next.6, label %fail.5
fail.5:
  store i32 %v.3, ptr %status, align 4
  br label %exit
next.6:
  %p.7 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  %v.8 = call ptr @rcl_frame_get(ptr %frame, i64 1, i64 1)
  call void @rcl_v_copy(ptr %v.8, ptr %p.7)
  %v.9 = call i32 @rcl_v_known(ptr %ctx, ptr %p.7, i32 1)
  %ok.10 = icmp eq i32 %v.9, 0
  br i1 %ok.10, label %next.12, label %fail.11
fail.11:
  store i32 %v.9, ptr %status, align 4
  br label %exit
next.12:
  %v.13 = call i32 @rcl_int_add(ptr %ctx, i32 3, ptr %p.1, ptr %p.7, ptr %out)
  %ok.14 = icmp eq i32 %v.13, 0
  br i1 %ok.14, label %next.16, label %fail.15
fail.15:
  store i32 %v.13, ptr %status, align 4
  br label %exit
next.16:
  br label %exit
exit:
  %d.0 = getelementptr inbounds [2 x i64], ptr %t, i64 0
  call void @rcl_v_drop(ptr %d.0)
  %d.1 = getelementptr inbounds [2 x i64], ptr %t, i64 1
  call void @rcl_v_drop(ptr %d.1)
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define internal i32 @e.5(ptr %ctx, ptr %frame, ptr %out) {
entry:
  %status = alloca i32, align 4
  store i32 0, ptr %status, align 4
  %v.1 = call ptr @rcl_frame_get(ptr %frame, i64 0, i64 2)
  call void @rcl_v_copy(ptr %v.1, ptr %out)
  %v.2 = call i32 @rcl_v_known(ptr %ctx, ptr %out, i32 1)
  %ok.3 = icmp eq i32 %v.2, 0
  br i1 %ok.3, label %next.5, label %fail.4
fail.4:
  store i32 %v.2, ptr %status, align 4
  br label %exit
next.5:
  br label %exit
exit:
  %r = load i32, ptr %status, align 4
  ret i32 %r
}

define i32 @main(i32 %argc, ptr %argv) {
entry:
  call void @rcl_abi_1()
  %v.1 = call i32 @rcl_run(i32 %argc, ptr %argv, ptr @program)
  ret i32 %v.1
}
