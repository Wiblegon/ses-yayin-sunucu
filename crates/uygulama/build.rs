fn main() {
    slint_build::compile("ui/ana.slint").expect("Slint arayüzü derlenemedi");

    // Windows: exe simgesi ve dosya bilgileri (Gezgin'de "OpenSpeak" olarak görünsün).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("simge/openspeak.ico")
            .set("ProductName", "OpenSpeak")
            .set("FileDescription", "OpenSpeak")
            .set("CompanyName", "OpenSpeak")
            .set("LegalCopyright", "OpenSpeak");
        r.compile().expect("Windows kaynakları (simge) eklenemedi");
    }
}