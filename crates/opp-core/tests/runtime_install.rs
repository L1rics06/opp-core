#[test]
fn install_before_first_use_is_honored() {
    assert!(!opp_core::runtime::is_installed());

    let runtime = tokio::runtime::Runtime::new().expect("测试运行时创建成功");
    opp_core::runtime::install(runtime.handle().clone());
    assert!(opp_core::runtime::is_installed());
    assert_eq!(opp_core::runtime::handle().id(), runtime.handle().id());

    let second = tokio::runtime::Runtime::new().expect("测试运行时创建成功");
    opp_core::runtime::install(second.handle().clone());
    assert_eq!(opp_core::runtime::handle().id(), runtime.handle().id());
}
