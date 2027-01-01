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
