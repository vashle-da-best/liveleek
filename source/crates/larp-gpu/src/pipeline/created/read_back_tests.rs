//! Shader bytes read back from the store (`Stored`, `super::super::bytes`).

use super::super::bytes;
use super::registration_tests::TestDir;
use super::*;

/// A store file of `bodies`, as `append` writes it.
fn store_of(bodies: &[&[u8]]) -> Vec<u8> {
    let mut file = SHADERS_TAG.to_vec();
    for body in bodies {
        file.extend_from_slice(&(body.len() as u32).to_le_bytes());
        file.extend_from_slice(body);
    }
    file
}

/// Each record of the store at `path`: its container's hash and its place.
fn places_in(path: &Path) -> Vec<(blake3::Hash, u64)> {
    let mut places = Vec::new();
    let whole = walk_stored(path, |hash, place| places.push((hash, place))).unwrap();
    assert_eq!(whole, std::fs::metadata(path).unwrap().len());
    places
}

/// A container of `len` bytes no other test has.
fn container(tag: &str, len: usize) -> Vec<u8> {
    let mut bytes = format!("read back test: {tag} ").into_bytes();
    assert!(bytes.len() <= len);
    bytes.resize(len, 0xa7);
    bytes
}

#[test]
fn a_container_is_read_back_from_its_place_unchanged() {
    let scratch = TestDir::new();
    let path = scratch.0.join(SHADERS_FILE);
    let bodies = [container("first", 300), container("second", 70_000), container("third", 31), Vec::new()];
    let bodies: Vec<&[u8]> = bodies.iter().map(Vec::as_slice).collect();
    std::fs::write(&path, store_of(&bodies)).unwrap();
    let places = places_in(&path);
    assert_eq!(places.len(), bodies.len());
    assert_eq!(places[0].1, SHADERS_TAG.len() as u64, "the first record is behind the tag");

    let store = Stored::at(path);
    for (body, &(hash, place)) in bodies.iter().zip(&places) {
        assert_eq!(hash, blake3::hash(body));
        let (read, at) = store.read(hash.as_bytes(), body.len(), place).expect("stored");
        assert!(&*read == *body, "other bytes than were stored");
        assert_eq!(at, place);
    }
    // Neither check alone lets other bytes through: the right place with a
    // wrong length, and the right length at another container's place, are
    // both answered with the container itself, found by its hash.
    let (second, third) = (places[1], places[2]);
    let (read, at) = store.read(second.0.as_bytes(), bodies[1].len(), third.1).expect("found by the walk");
    assert!(&*read == bodies[1]);
    assert_eq!(at, second.1);
    assert!(store.read(second.0.as_bytes(), bodies[1].len() - 1, second.1).is_none(), "no container of that length");
    // A place past the end of the file, and a hash the store has not.
    let (read, at) = store.read(third.0.as_bytes(), bodies[2].len(), 1 << 40).expect("found by the walk");
    assert!(&*read == bodies[2]);
    assert_eq!(at, third.1);
    assert!(store.read(blake3::hash(b"never stored").as_bytes(), 12, third.1).is_none());
}

/// Another instance sharing the cache folder cut the store at its own
/// boundary and wrote on (`Disk::seeded` says how that can happen): the
/// record at a remembered place is then another container's, of the same
/// length here, so that only the hash can tell.
#[test]
fn changed_bytes_at_a_place_are_detected_and_the_store_walked_once() {
    let scratch = TestDir::new();
    let path = scratch.0.join(SHADERS_FILE);
    let (a, b, c) = (container("kept", 500), container("moved", 4_000), container("other", 4_000));
    std::fs::write(&path, store_of(&[&a, &b])).unwrap();
    let was = places_in(&path)[1].1;
    let hash = blake3::hash(&b);

    let store = Stored::at(path.clone());
    // (This store's own count: the run's total is shared with other tests.)
    let walks = || store.walks.load(Ordering::Relaxed);
    let before = walks();
    assert_eq!(store.read(hash.as_bytes(), b.len(), was).expect("stored").1, was);
    assert_eq!(walks(), before, "found at its place: the file is not walked");

    // Elsewhere in the file now: recovered, and its new place told.
    std::fs::write(&path, store_of(&[&a, &c, &b])).unwrap();
    let now = places_in(&path)[2].1;
    assert_ne!(now, was);
    let (read, at) = store.read(hash.as_bytes(), b.len(), was).expect("recovered by the walk");
    assert!(*read == *b, "other bytes than were stored");
    assert_eq!(at, now);
    assert_eq!(walks(), before + 1);
    // From its new place no walk is needed; from the stale one the walk
    // already made answers, the file being as long as it was then.
    assert_eq!(store.read(hash.as_bytes(), b.len(), now).expect("stored").1, now);
    assert_eq!(store.read(hash.as_bytes(), b.len(), was).expect("recovered").1, now);
    assert_eq!(walks(), before + 1, "one walk for one state of the file");

    // No longer in the file at all: refused, never another container's bytes.
    std::fs::write(&path, store_of(&[&a, &c])).unwrap();
    assert!(store.read(hash.as_bytes(), b.len(), was).is_none());
    assert!(store.read(hash.as_bytes(), b.len(), now).is_none());
    assert_eq!(walks(), before + 2, "the changed file is walked once, not once for each reader");
    // What it does hold is still given back.
    let kept = blake3::hash(&a);
    assert!(*store.read(kept.as_bytes(), a.len(), SHADERS_TAG.len() as u64).expect("stored").0 == *a);

    // The file removed: refused, no panic.
    std::fs::remove_file(&path).unwrap();
    let gone = Stored::at(path);
    assert!(gone.read(kept.as_bytes(), a.len(), SHADERS_TAG.len() as u64).is_none());
}

/// A save's append tells where each container went, the way a later read
/// takes it, and bytes let go after it come back the same through the
/// shader's own accessor.
#[test]
fn a_saved_container_is_let_go_and_comes_back_through_its_shader() {
    let scratch = TestDir::new();
    let path = scratch.0.join(SHADERS_FILE);
    let bodies = [container("saved first", 2_000), container("saved second", 90_000), container("saved later", 64)];
    let shaders: Vec<Arc<Shader>> = bodies.iter().map(|body| super::super::shader("pixel", body)).collect();

    // Into a new file (the tag goes first), then at its end.
    let (whole, first) = append_placed(&path, 0, &shaders[..2]).unwrap();
    let (end, later) = append_placed(&path, whole, &shaders[2..]).unwrap();
    assert_eq!(end, std::fs::metadata(&path).unwrap().len());
    assert_eq!(later[0].1, whole);
    let placed: Vec<u64> = first.iter().chain(&later).map(|(_, place)| *place).collect();
    let walked = places_in(&path);
    assert_eq!(placed, walked.iter().map(|(_, place)| *place).collect::<Vec<_>>());
    for ((shader, _), (hash, _)) in first.iter().chain(&later).zip(&walked) {
        assert_eq!(hash.as_bytes(), &shader.full_hash);
    }

    let store = Stored::at(path);
    for ((shader, body), place) in shaders.iter().zip(&bodies).zip(placed) {
        shader.original.stored_at(place);
        // `keep` (the switch off): nothing goes, and nothing is read.
        assert!(!bytes::release_in(shader, false, || true));
        assert!(shader.original.in_memory().is_some());
        // Let go: its translation is in the pack, the store has its bytes.
        assert!(bytes::release_in(shader, true, || true));
        assert!(shader.original.in_memory().is_none());
        assert_eq!(shader.original.len(), body.len());

        let reads = bytes::read_back_counts();
        let back = bytes::original_from(shader, Some(&store)).expect("read back");
        assert!(*back == **body, "other bytes than the title passed");
        let after = bytes::read_back_counts();
        assert!(after[0] > reads[0] && after[1] >= reads[1] + body.len() as u64, "counted for the memory line");
        // Read back is not kept: the next reader reads again.
        assert!(shader.original.in_memory().is_none());
    }

    // With no store to read from (no cache folder), a reader goes without
    // and it is counted: nothing let go would be in that state, but nothing
    // is made up either.
    let refused = bytes::read_back_counts()[4];
    assert!(bytes::original_from(&shaders[0], None).is_none());
    assert!(bytes::read_back_counts()[4] > refused);
}

/// The start's reading of the store tells each resolved shader its place
/// only when the bytes read are the run's own store.
#[test]
fn shaders_resolved_from_the_runs_store_know_their_place() {
    let bodies = [container("listed first", 900), container("listed second", 120)];
    let file = store_of(&[&bodies[0], &bodies[1]]);
    let short = |body: &[u8]| short_hash(blake3::hash(body));

    let mut other = ListedShaders::new(&file);
    let first = other.resolve("vertex", short(&bodies[0])).unwrap();
    assert_eq!(first.original.place(), None, "bytes of some other file place nothing");

    let mut own = ListedShaders::new(&file).of_store();
    let second = own.resolve("vertex", short(&bodies[1])).unwrap();
    assert_eq!(second.original.place(), Some(SHADERS_TAG.len() as u64 + 4 + bodies[0].len() as u64));
    // One the title passed first (in memory, no place) learns its place
    // when the store's copy is resolved.
    let again = own.resolve("vertex", short(&bodies[0])).unwrap();
    assert!(Arc::ptr_eq(&again, &first));
    assert_eq!(first.original.place(), Some(SHADERS_TAG.len() as u64));
    // Neither translated nor in a pack: both still wait in memory.
    assert!(first.original.in_memory().is_some() && second.original.in_memory().is_some());
}
