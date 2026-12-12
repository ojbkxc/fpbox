//! A stable name for this daemon across reconnects.
//!
//! The relay uses it to reconcile: sessions it still believes are running under
//! this instance but the daemon no longer knows about are gone. Losing the id
//! on restart would make every reconnect look like a different machine.

use std::path::Path;

const FILE: &str = "instance_id";

pub fn instance_id(state_dir: &Path) -> std::io::Result<String> {
  std::fs::create_dir_all(state_dir)?;
  let path = state_dir.join(FILE);
  if let Ok(text) = std::fs::read_to_string(&path) {
    let trimmed = text.trim();
    if is_valid(trimmed) {
      return Ok(trimmed.to_string());
    }
  }
  let mut id = String::with_capacity(32);
  for _ in 0..16 {
    id.push_str(&format!("{:02x}", rand::random::<u8>()));
  }
  std::fs::write(&path, &id)?;
  Ok(id)
}

fn is_valid(value: &str) -> bool {
  value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
  use super::*;

  fn tempdir() -> std::path::PathBuf {
    let mut suffix = String::new();
    for _ in 0..8 {
      suffix.push_str(&format!("{:02x}", rand::random::<u8>()));
    }
    let dir = std::env::temp_dir().join(format!("fpbox-hostd-instance-{suffix}"));
    std::fs::create_dir_all(&dir).unwrap();
    dir
  }

  #[test]
  fn the_id_is_created_once_and_survives_a_restart() {
    let dir = tempdir();
    let first = instance_id(&dir).unwrap();
    assert_eq!(first.len(), 32);
    assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let second = instance_id(&dir).unwrap();
    assert_eq!(first, second);
    std::fs::remove_dir_all(&dir).ok();
  }

  #[test]
  fn a_garbage_file_is_replaced_rather_than_trusted() {
    let dir = tempdir();
    std::fs::write(dir.join(FILE), "not-an-id").unwrap();
    let id = instance_id(&dir).unwrap();
    assert!(is_valid(&id));
    assert_ne!(id, "not-an-id");
    std::fs::remove_dir_all(&dir).ok();
  }
}
