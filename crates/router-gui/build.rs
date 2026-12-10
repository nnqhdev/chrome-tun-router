fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../assets/app.ico");
        res.set("ProductName", "Chrome TUN Router");
        res.set("FileDescription", "Chrome TUN Router");
        res.compile().expect("failed to compile Windows resource");
    }
}
