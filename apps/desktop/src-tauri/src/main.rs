// HubInFlowCode 데스크톱 앱 진입점
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    hfc_desktop_lib::run()
}
