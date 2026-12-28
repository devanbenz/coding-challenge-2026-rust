//! All your code, including helper functions, needs to go into this file

use std::collections::{HashMap, HashSet};

use crate::query::Query;
use crate::table::Table;

type DvHistogramBuckets = HashMap<u32, u32>;
type DistinctGroups = HashSet<u32>;

const BYTES_PER_MAXIMUM: u32 = 4;

fn logical_groups_per_block(budget: u32, total_entries: u32) -> u32 {
    return (total_entries).div_ceil(budget);
}

/// From a table (five columns) construct statistics inside the zero-initialized region of 16 kB
/// To fit the statistics we need to essentially store a histogram of data, encoding it in a bitpacked way
/// [ # of rows (u32) | Maximum value (u32) .... N Maximum value (u32) ]
/// ^^ This would work with SELECT c FROM t WHERE c > x -- It would not work for group by though.
/// First I will start out naive -- given 16 kB - 4 bytes how many rows wrt to the number of buckets, we don't care about granularity.
///
#[allow(unused_variables)]
pub fn build_statistics(table: &Table, statistics: &mut [u8]) {
    let mut histogram = DvHistogramBuckets::new();
    let mut distinct_groups = DistinctGroups::new();
    let mut group_counts: [u32; 5] = [0; 5];

    for (index, col) in table.columns.iter().enumerate() {
        for value in *col {
            distinct_groups.insert(*value);
        }
        let groups_len = distinct_groups.len() as u32;
        group_counts[index] = groups_len;
        let bytes = groups_len.to_le_bytes();

        // Serialize group counts
        statistics[(index * bytes.len())..(index * bytes.len()) + bytes.len()]
            .copy_from_slice(&bytes);
        distinct_groups.clear();
    }

    let header_bytes = group_counts.len() as u32 * BYTES_PER_MAXIMUM;
    let available_bytes = statistics.len() as u32 - header_bytes;
    let max_available_slots = available_bytes / BYTES_PER_MAXIMUM;
    let columns = group_counts.len() as u32;
    let slots_per_filter = max_available_slots / columns;
    // Optimization that allows single "max" across all groups
    let shared_savings = columns - 1;
    let logical_budget = (slots_per_filter + shared_savings) * columns;

    let groups_per_block = choose_groups_per_block(logical_budget, columns, &group_counts);

    let mut shared_maximas: [u32; 5] = [0u32; 5];

    let mut maximas = vec![];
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
            let mut sorted_value_chunks = Vec::new();
            sorted_value_chunks.reserve(histogram.len());

            for value in histogram.values() {
                sorted_value_chunks.push(value.to_owned())
            }
            sorted_value_chunks.sort_unstable();
            let mut chunks = sorted_value_chunks.chunks(groups_per_block as usize);

            if index == 0 {
                if let Some(value) = chunks.next_back() {
                    let last_maxima = *value.last().unwrap();
                    shared_maximas[max_index] = last_maxima;
                    let bytes = last_maxima.to_le_bytes();

                    let stats_index_start = 20 + (bytes.len() * max_index);
                    statistics[stats_index_start..stats_index_start + bytes.len()]
                        .copy_from_slice(&bytes);
                }
            }

            for chunk in chunks {
                let local_maxima = chunk.last().unwrap().to_owned();
                maximas.push(local_maxima);
            }

            histogram.clear();
        }
    }

    // Starting index is 40 since we are now filling out data bytes
    let mut stats_index = 40;
    for maxima in maximas {
        let maxima_bytes = maxima.to_le_bytes();
        statistics[stats_index..stats_index + maxima_bytes.len()].copy_from_slice(&maxima_bytes);
        stats_index += maxima_bytes.len();
    }
}

pub fn logical_block_count(groups_per_block: u32, filter_cols: u32, group_sizes: &[u32]) -> u32 {
    let mut total = 0;
    for group_size in group_sizes {
        total += group_size.div_ceil(groups_per_block);
    }

    return total * filter_cols;
}

pub fn choose_groups_per_block(budget: u32, filter_cols_count: u32, group_sizes: &[u32]) -> u32 {
    let total_entries = group_sizes.iter().sum::<u32>() * filter_cols_count;
    let mut k = logical_groups_per_block(budget, total_entries);
    let mut logical_blocks = logical_block_count(k, filter_cols_count, group_sizes);

    while logical_blocks > budget {
        k += 1;
        logical_blocks = logical_block_count(k, filter_cols_count, group_sizes);
    }

    return k;
}

/// Interpret your statistics to provide a (lower, upper) cardinality estimate
#[allow(unused_variables)]
pub fn estimate(statistics: &[u8], query: &Query) -> (u64, u64) {
    println!("{:?}", statistics);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_logical_blocks() {
        assert_eq!(logical_groups_per_block(4_110, 12_270), 3);
        assert_eq!(logical_groups_per_block(4_110, 12_331), 4);
    }
    #[test]
    fn test_logical_block_count() {
        assert_eq!(logical_block_count(3, 1, &[4, 2]), 3);
        assert_eq!(
            logical_block_count(3, 5, &[1201, 601, 301, 201, 150]),
            4_100
        );
    }

    #[test]
    fn test_choose_k() {
        assert_eq!(
            choose_groups_per_block(4_110, 5, &[1201, 601, 301, 201, 150]),
            3
        );
        assert_eq!(
            choose_groups_per_block(4_110, 5, &[1201, 601, 301, 201, 161]),
            4
        );
        assert_eq!(
            choose_groups_per_block(4_110, 5, &[1201, 601, 301, 201, 156]),
            3
        );
        assert_eq!(choose_groups_per_block(40, 5, &[5, 5, 1, 1, 1]), 3);
    }
}
