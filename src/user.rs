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
    // Empty table: all-zero statistics already decode as zero groups.
    if table.num_rows() == 0 {
        return;
    }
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

            // Every list for this filter column ends at the column's global maximum,
            // so its final block is stored once in the header (bytes 20..40), not per list.
            if let Some(value) = chunks.next_back() {
                let last_maxima = *value.last().unwrap();
                shared_maximas[max_index] = last_maxima;
                let bytes = last_maxima.to_le_bytes();

                let stats_index_start = 20 + (bytes.len() * max_index);
                statistics[stats_index_start..stats_index_start + bytes.len()]
                    .copy_from_slice(&bytes);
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

pub fn decode_group_counts(statistics: &[u8]) -> [u32; 5] {
    // 5 groups with 4 bytes each
    const INDEX: usize = BYTES_PER_MAXIMUM as usize * 5;
    let group_counts_bytes = &statistics[0..INDEX];
    let mut output: [u32; 5] = [0; 5];

    for index in 0..output.len() {
        let index_start = index * BYTES_PER_MAXIMUM as usize;
        let index_end = index_start + BYTES_PER_MAXIMUM as usize;
        let bytes: [u8; 4] = group_counts_bytes[index_start..index_end]
            .try_into()
            .expect("Should create a sub-slice with exactly 4 bytes");
        let logical_group_size = u32::from_le_bytes(bytes);
        output[index] = logical_group_size;
    }

    output
}

pub fn decode_global_maximas(statistics: &[u8]) -> [u32; 5] {
    // 5 groups with 4 bytes each
    const INDEX: usize = BYTES_PER_MAXIMUM as usize * 5;
    // Stop at 40th index
    const END_INDEX: usize = (BYTES_PER_MAXIMUM as usize * 5) * 2;
    let group_counts_bytes = &statistics[INDEX..END_INDEX];
    let mut output: [u32; 5] = [0; 5];

    for index in 0..output.len() {
        // Start at 20th index
        let index_start = index * BYTES_PER_MAXIMUM as usize;
        let index_end = index_start + BYTES_PER_MAXIMUM as usize;
        let bytes: [u8; 4] = group_counts_bytes[index_start..index_end]
            .try_into()
            .expect("Should create a sub-slice with exactly 4 bytes");
        let logical_global_maxima = u32::from_le_bytes(bytes);
        output[index] = logical_global_maxima;
    }

    output
}

/// Interpret your statistics to provide a (lower, upper) cardinality estimate
#[allow(unused_variables)]
pub fn estimate(statistics: &[u8], query: &Query) -> (u64, u64) {
    let filter_col = query.filter_column;
    let group_col = query.group_column;
    let sum_col = query.sum_column;
    let x = query.filter_constant;
    let y = query.having_constant;

    let decoded_group_counts = decode_group_counts(&statistics);
    let decoded_global_maximas = decode_global_maximas(&statistics);

    // Every column has the same row count, so one empty column means an empty table.
    let group_count = decoded_group_counts[group_col];
    if group_count == 0 || decoded_global_maximas[filter_col] <= x {
        return (0, 0);
    }

    // Recompute K exactly the way build_statistics did.
    let columns = decoded_group_counts.len() as u32;
    let header_bytes = columns * BYTES_PER_MAXIMUM;
    let max_available_slots = (statistics.len() as u32 - header_bytes) / BYTES_PER_MAXIMUM;
    let logical_budget = (max_available_slots / columns + (columns - 1)) * columns;
    let k = choose_groups_per_block(logical_budget, columns, &decoded_group_counts);

    // Stored maxima per (group, filter) list. The final block of every list is the filter
    // column's global maximum, stored once in the header (bytes 20..40).
    let stored_blocks =
        |group: usize| -> usize { decoded_group_counts[group].div_ceil(k) as usize - 1 };

    // Lists are written group-major, filter-minor, starting at byte 40.
    let mut offset = 40;
    for group in 0..group_col {
        offset += stored_blocks(group) * columns as usize * BYTES_PER_MAXIMUM as usize;
    }
    offset += stored_blocks(group_col) * filter_col * BYTES_PER_MAXIMUM as usize;

    let mut block_maxima: Vec<u32> = statistics[offset..]
        .chunks_exact(BYTES_PER_MAXIMUM as usize)
        .take(stored_blocks(group_col))
        .map(|bytes| u32::from_le_bytes(bytes.try_into().unwrap()))
        .collect();
    block_maxima.push(decoded_global_maximas[filter_col]);

    // Sorted blocks: the first block whose maximum passes c > x is the only uncertain one.
    // Its maximum is a real group that passes; every later block passes entirely.
    let block_count = block_maxima.len() as u32;
    let last_block_size = group_count - (block_count - 1) * k;
    let block_size = |i: usize| {
        if i as u32 == block_count - 1 {
            last_block_size
        } else {
            k
        }
    };

    let first_pass = block_maxima
        .iter()
        .position(|&maximum| maximum > x)
        .expect("global maximum > x, so the final block passes");
    let later: u32 = (first_pass + 1..block_maxima.len()).map(block_size).sum();
    let where_lower = (1 + later) as u64;
    let where_upper = (block_size(first_pass) + later) as u64;

    // HAVING SUM(s) > y. Sums are of u32 values, so they never go negative.
    let sum_max = decoded_global_maximas[sum_col];
    if sum_max == 0 {
        // Every s is 0, so every sum is 0 <= y.
        return (0, 0);
    }
    let constant_sum_value = decoded_group_counts[sum_col] == 1;
    let lower = if constant_sum_value && sum_max as u64 > y {
        // s is constant c > y: any nonempty group sums to at least c.
        where_lower
    } else if sum_col == filter_col && y <= x as u64 {
        // Every surviving row has s = c > x, so each surviving group sums to at least x + 1.
        where_lower
    } else if sum_col == group_col && y == 0 {
        // SUM = rows * key, positive unless the key is 0. At most one group has key 0.
        where_lower - 1
    } else {
        0
    };

    (lower, where_upper)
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
