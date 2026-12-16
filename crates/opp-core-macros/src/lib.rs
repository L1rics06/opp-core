//! opp-core 的过程宏：`#[op]` 与 `register_ops!`（占位实现，由后续阶段完成）。

/// 占位实现：展开时注入一条编译错误，原函数原样透传；真正的展开逻辑由后续阶段完成。
#[proc_macro_attribute]
pub fn op(
    _attr: proc_macro::TokenStream,
    item: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    let mut output: proc_macro::TokenStream =
        quote::quote! { compile_error!("#[opp_core::op] 尚未实现"); }.into();
    output.extend(item);
    output
}

/// 占位实现：展开为一条编译错误；真正的展开逻辑由后续阶段完成。
#[proc_macro]
pub fn register_ops(_input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    quote::quote! { compile_error!("register_ops! 尚未实现"); }.into()
}
