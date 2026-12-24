use super::*;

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
