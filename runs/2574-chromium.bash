# The Chromium archive fetch for the macOS soak.
download_chromium() {
    curl --fail --silent --show-error --location --max-time "$3" "$1" -o "$2"
}
