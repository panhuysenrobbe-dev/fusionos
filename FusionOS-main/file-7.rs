match ota_verify::verify(&ANCHOR, &TARGET, current_version + 1, MAX_IMAGE, buf) {
    Ok(image) => storage::apply_staged_then_flip(image), // must be atomic
    Err(e) => log::warn!("ota rejected: {}", e.as_str()),
}