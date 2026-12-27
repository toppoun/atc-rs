use super::*;

/// It is as long as what is visible, it is in the bar, and it is at an end of the bar only if the
/// array is.
#[test]
fn a_thumb_tells_where_the_visible_part_is() {
    for total in [1, 2, 7, 30, 1000, 200_000, u64::MAX / 4] {
        for count in [1, 2, 5, 40].into_iter().filter(|count| *count <= total) {
            for length in 0..40 {
                for least in [1, 3] {
                    let last = total - count;
                    let mut before = 0;
                    let near = [0, 1, 2, last / 3, last / 2, last - last / 5];
                    let far = [last.saturating_sub(1), last];
                    for first in near.into_iter().chain(far).filter(|first| *first <= last) {
                        let context = format!("{first} of {total} by {count} in {length}");
                        let (at, size) = thumb(length, &(first..first + count), total, least);
                        assert!(size >= least.min(length), "{context}");
                        assert!(at + size <= length, "{context}");
                        if length > size + 1 {
                            assert_eq!(at == 0, first == 0, "{context}");
                            assert_eq!(at + size == length, first == last, "{context}");
                        }
                        if last > 2 {
                            assert!(at >= before || first < 2, "{context}");
                            before = at;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(thumb(20, &(0..10), 40, 1), (0, 5));
    assert_eq!(thumb(20, &(30..40), 40, 1), (15, 5));
}

/// From any place both ends can be reached, nothing jumps when it begins, and the way back leads to
/// where it was.
#[test]
fn a_way_leads_to_both_ends_from_everywhere() {
    for (before, after) in [(0.0, 20.0), (3.0, 17.0), (20.0, 0.0), (0.0, 0.0)] {
        for from in [0, 300, 999] {
            for is_fine in [false, true] {
                let mut way = Way::new(50.0, before, after);
                assert!(way.to(50.3, is_fine).is_none());
                let mut last = 0;
                for step in -240..=240 {
                    let moved = way.to(50.0 + step as f32 / 10.0, is_fine).unwrap();
                    let place = moved.place(from, 999);
                    assert!(place >= last && place <= 999);
                    last = place;
                    if step == -240 {
                        assert_eq!(place, 0);
                    }
                }
                assert_eq!(last, 999);
                let moved = way.to(50.0 + 24.0, is_fine).unwrap();
                assert!(moved.is_end());
                // The slack of the beginning is only as wide as half a cell.
                let near = way.to(way.at, is_fine).unwrap().place(from, 999);
                assert_eq!(near, from);
                assert!((way.at - 50.0).abs() <= 0.5);
            }
        }
    }
    // Where there are fewer of them than before, the last one is the end.
    assert_eq!(Moved::On(0.0).place(50, 3), 3);
    assert_eq!(Moved::Back(1.0).place(50, 3), 3);
}

/// 10 rows in the first second or so, twice as many each 0.6 seconds later, and 1000 rows in a few
/// seconds.
#[test]
fn a_height_grows_faster_and_faster() {
    let at = |tenths: u64, total| pulled(Duration::from_millis(tenths * 100), total);
    assert_eq!(at(0, 1000), 0);
    assert!((5..=11).contains(&at(6, 1000)), "{}", at(6, 1000));
    for total in [10, 100, 1000, 200_000] {
        let rows: Vec<_> = (0..100).map(|tenths| at(tenths, total)).collect();
        assert!(rows.is_sorted());
        let most = (total / 4).max(60) / 10;
        let steps = rows.windows(2).map(|rows| rows[1] - rows[0]);
        assert!(steps.max().unwrap() <= most + 1, "{total}");
    }
    let whole = (0..200).find(|tenths| at(*tenths, 1000) >= 1000).unwrap();
    assert!((40..=80).contains(&whole), "{whole}");
}
