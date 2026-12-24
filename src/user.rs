//! All your code, including helper functions, needs to go into this file

use std::collections::{HashMap, HashSet};

use crate::query::Query;
use crate::table::Table;

type DvHistogramBuckets = HashMap<u32, u32>;

/// From a table (five columns) construct statistics inside the zero-initialized region of 16 kB
/// To fit the statistics we need to essentially store a histogram of data, encoding it in a bitpacked way
/// [ # of rows (u32) | Maximum value (u32) .... N Maximum value (u32) ]
/// ^^ This would work with SELECT c FROM t WHERE c > x -- It would not work for group by though.
/// First I will start out naive -- given 16 kB - 4 bytes how many rows wrt to the number of buckets, we don't care about granularity.
///
#[allow(unused_variables)]
pub fn build_statistics(table: &Table, statistics: &mut [u8]) {
    let mut histogram = DvHistogramBuckets::new();
    let mut frequency_map = DvHistogramBuckets::new();
    let mut total_bytes = 0;
    // Need to iterate over buckets where we have nested columns
    // [[1, 2, 3, 4], [4, 4, 5, 5], [0, 1, 0, 0], [99, 88, 77, 66]]
    // id   g   c    a
    // 1    4   0   99
    // 2    4   1   88
    // 3    5   0   77
    // 4    5   0   66
    //
    // g distinct value maximums
    // [4: 2, 5: 4]
    // [4: 1, 5: 0]
    // [4: 99, 5: 77]
    // [4: 4, 5: 5]
    //
    // c distinct value maximums
    // [0: 99, 1: 88]
    // [0: 5, 1: 4]
    // [0: 4, 1: 2]
    // [0: 0, 1: 1]
    //
    // a distinct value maximums
    // [99: 1, 88: 2, 77: 3, 66: 4]
    // [99: 4, 88: 4, 77: 5, 66: 5]
    // [99: 0, 88: 1, 77: 0, 66: 0]
    // [99: 99, 88: 88, 77: 77, 66: 66]
    //
    // Invariants that should hold for frequency mapping
    // - Sum of frequencies = number of distinct groups
    // - Number of distinct maxima <= number of distinct groups
    //
    // With all of this data packed in to the frequency map + histogram total bytes: 20404
    // we are 4020 bytes over the limit -- that means we need to fold some groups in to each other
    for index in 0..table.columns.len() {
        for max_index in 0..table.columns.len() {
            for pair in table.columns[index].iter().zip(table.columns[max_index]) {
                histogram
                    .entry(*pair.0)
                    .and_modify(|value| {
                        if *value < *pair.1 {
                            *value = *pair.1
                        }
                    })
                    .or_insert(*pair.1);
            }
            for group_max in histogram.values() {
                frequency_map
                    .entry(*group_max)
                    .and_modify(|value| *value += 1)
                    .or_insert(1);
            }

            assert!(frequency_map.len() <= histogram.len());
            assert_eq!(
                frequency_map.values().sum::<u32>() as usize,
                histogram.len()
            );
            let bytes = std::cmp::min(4 * histogram.len(), 8 * frequency_map.len());
            if 4*histogram.len() > 8*frequency_map.len() {

            }
            println!("minimum: {}", bytes);
            total_bytes += bytes;

            frequency_map.clear();
            histogram.clear();
        }
    }

    println!("total bytes: {}", total_bytes);
}

/// Interpret your statistics to provide a (lower, upper) cardinality estimate
#[allow(unused_variables)]
pub fn estimate(statistics: &[u8], query: &Query) -> (u64, u64) {
    todo!("Your implementation goes here!")
}
