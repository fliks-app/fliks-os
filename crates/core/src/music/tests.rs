use super::*;
use crate::api::tests::{change_account, cleanup, client, serve};
use queue::Repeat;

#[test]
fn an_album_gives_its_songs_and_skips_what_has_no_file() {
    let json = r#"{"id":10,"type":"album","title":"Album A","posterUrl":"/p","album":{"primaryType":"Album","release":{"coverUrl":"/c","albumGain":-7.0},
        "artists":[{"id":3,"name":"A","joinPhrase":" & "},{"id":4,"name":"B","creditedName":"Bee"}],
        "tracks":[{"itemId":501,"title":"One","hasFile":true,"trackNumber":"1","durationSeconds":215.3,"gain":-7.2,"peak":0.98,
                   "artists":[{"id":3,"name":"A"}],"karaoke":null},
                  {"itemId":502,"title":"Two","hasFile":false},{"itemId":503,"title":"Three","hasFile":true,"orphaned":true},{"title":"no id"}]}}"#;
    let media: Media = serde_json::from_str(json).unwrap();
    assert_eq!(by(&media.album.as_ref().unwrap().artists), "A & Bee");
    let tracks = media.tracks();
    assert_eq!(tracks.len(), 3);
    let songs: Vec<Song> = tracks.iter().filter_map(Track::song).collect();
    assert_eq!(songs.len(), 1);
    assert_eq!((songs[0].item, songs[0].album, songs[0].cover.as_deref(), songs[0].by.as_str()), (501, 10, Some("/c"), "A"));
}

#[test]
fn a_playlist_row_plays_its_track_and_not_itself() {
    let json = r#"[{"itemId":77,"media":{"id":10,"type":"album"},"track":{"itemId":501,"title":"One","artists":["A","B"],"albumTitle":"Album A",
        "mediaId":10,"mediaFileId":900}},{"itemId":78,"media":{"id":5,"type":"movie"},"track":null},
        {"itemId":79,"track":{"itemId":502,"title":"Two","artists":[],"mediaId":10,"mediaFileId":null}}]"#;
    let List(rows) = serde_json::from_str::<List<PlaylistRow>>(json).unwrap();
    let songs: Vec<Song> = rows.into_iter().filter_map(PlaylistRow::song).collect();
    assert_eq!(songs.iter().map(|s| (s.item, s.by.as_str())).collect::<Vec<_>>(), [(501, "A, B")]);
}

#[test]
fn albums_are_sorted_like_in_the_other_apps() {
    let group = |json: &str| serde_json::from_str::<Entry>(json).unwrap().group();
    assert_eq!(group(r#"{"title":"a","primaryType":"Album"}"#), Group::Album);
    assert_eq!(group(r#"{"title":"a","primaryType":"EP","secondaryTypes":["Live"]}"#), Group::Single);
    assert_eq!(group(r#"{"title":"a","primaryType":"Album","secondaryTypes":["Compilation","Live"]}"#), Group::Compilation);
    assert_eq!(group(r#"{"title":"a","primaryType":"Album","secondaryTypes":["Live"]}"#), Group::Other);
    assert_eq!(group(r#"{"title":"a"}"#), Group::Other);
}

#[test]
fn the_last_page_is_found_whatever_their_number() {
    for pages in [0, 1, 2, 3, 7, 8, 9, 100] {
        assert_eq!(last(|n| Ok(n <= pages)).unwrap(), pages);
    }
}

#[test]
fn a_playlist_shows_its_own_cover_or_those_of_four_albums() {
    let list = |own: Option<&str>, count: usize| {
        let posters: Vec<String> = (0..count).map(|i| format!("/{i}")).collect();
        serde_json::from_value::<Playlist>(serde_json::json!({"id": 1, "name": "A", "coverImageUrl": own, "posters": posters}))
            .unwrap()
            .picture()
    };
    assert_eq!(list(Some("/own"), 4).as_deref(), Some("/own"));
    assert_eq!(list(None, 4).as_deref(), Some("/0\n/1\n/2\n/3"));
    assert_eq!((list(None, 2).as_deref(), list(None, 0)), (Some("/0"), None));
}

#[test]
fn another_app_starts_its_queue_where_it_stands_or_at_the_next_song_there() {
    let base = serve(|target, _, _| {
        let track = |id: i64, file: bool| serde_json::json!({"itemId": id, "title": "One", "hasFile": file, "mediaId": 7});
        let body = match target {
            "GET /api/media/7" => {
                serde_json::json!({"id": 7, "title": "Album A", "album": {"tracks": [track(1, false), track(2, true), track(3, true)]}})
            }
            t if t.starts_with("GET /api/tracks?ids=") => serde_json::json!([track(3, true), track(1, false), track(2, true)]),
            _ => return (404, "{}".into()),
        };
        (200, body.to_string())
    });
    let c = client("asked", &base, Some(("a", "r")));
    let ask = |items: &[i64], index| {
        let listen =
            Listen { album: 7, items: items.to_vec(), index, shuffled: true, repeat: Repeat::All, at: 61.5, paused: false, spoken: false };
        asked(&c, c.turn(), &listen).unwrap().map(|(q, at)| {
            assert_eq!((q.shuffled(), q.repeat), (true, Repeat::All));
            (q.songs().map(|s| s.item).collect::<Vec<_>>(), q.at(), at)
        })
    };
    assert_eq!(ask(&[3, 2, 3], 2), Some((vec![3, 2, 3], 2, 61.5)), "a song can be there twice");
    assert_eq!(ask(&[3, 1, 2], 1), Some((vec![3, 2], 1, 0.0)), "the song has no file");
    assert_eq!(ask(&[3, 2, 9], 2), None, "nothing after it");
    assert_eq!(ask(&[], 0), Some((vec![2, 3], 0, 0.0)), "the whole album");
    assert!(asked(&c, c.turn(), &Listen { album: 8, ..Listen::default() }).is_err());
    let turn = c.turn();
    change_account(&c);
    assert!(asked(&c, turn, &Listen { album: 7, ..Listen::default() }).is_err(), "never as another account");
    cleanup(&c);
}
