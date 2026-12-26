#![allow(unused_variables, dead_code, non_snake_case)]

pub const INSERT_SORT_NUM_ITEM: i64 = 16;

/// Makes suffix array p of x. x becomes inverse of p. p and x are both of size
/// n+1. Contents of x[0..n-1] are integers in the range l..k-1. Original
/// contents of x[n] is disregarded, the n-th symbol being regarded as
/// end-of-string smaller than all other symbols.
///
/// Original C global function `QSufSortSuffixSort` from `minibwa/QSufSort.c:56`.
pub fn QSufSortSuffixSort(
    V: &mut [i64],
    I: &mut [i64],
    numChar: i64,
    largestInputSymbol: i64,
    smallestInputSymbol: i64,
    skipTransform: i32,
) {
    let mut numSortedPos = 1i64;
    if skipTransform == 0 {
        let mut numSymbolAggregated = 0;
        let newAlphabetSize = QSufSortTransform(
            V,
            I,
            numChar,
            largestInputSymbol,
            smallestInputSymbol,
            numChar,
            &mut numSymbolAggregated,
        );
        QSufSortBucketSort(V, I, numChar, newAlphabetSize);
        I[0] = -1;
        V[numChar as usize] = 0;
        numSortedPos = numSymbolAggregated;
    }

    while I[0] >= -numChar {
        let mut i = 0i64;
        let mut negatedSortedGroupLength = 0i64;
        loop {
            let s = I[i as usize];
            if s < 0 {
                i -= s;
                negatedSortedGroupLength += s;
            } else {
                if negatedSortedGroupLength != 0 {
                    I[(i + negatedSortedGroupLength) as usize] = negatedSortedGroupLength;
                    negatedSortedGroupLength = 0;
                }
                let j = V[s as usize] + 1;
                QSufSortSortSplit(V, I, i, j - 1, numSortedPos);
                i = j;
            }
            if i > numChar {
                break;
            }
        }
        if negatedSortedGroupLength != 0 {
            I[(i + negatedSortedGroupLength) as usize] = negatedSortedGroupLength;
        }
        numSortedPos *= 2;
    }
}

/// Original C global function `QSufSortGenerateSaFromInverse` from `minibwa/QSufSort.c:101`.
pub fn QSufSortGenerateSaFromInverse(V: &[i64], I: &mut [i64], numChar: i64) {
    for i in 0..=numChar as usize {
        I[V[i] as usize] = i as i64 + 1;
    }
}

/// Sorting routine called for each unsorted group. Sorts the array of integers
/// (suffix numbers) of length n starting at p. The algorithm is a ternary-split
/// quicksort taken from Bentley & McIlroy, "Engineering a Sort Function",
/// Software -- Practice and Experience 23(11), 1249-1265 (November 1993). This
/// function is based on Program 7.
///
/// Original C static function `QSufSortSortSplit` from `minibwa/QSufSort.c:113`.
pub fn QSufSortSortSplit(
    V: &mut [i64],
    I: &mut [i64],
    lowestPos: i64,
    highestPos: i64,
    numSortedChar: i64,
) {
    let numItem = highestPos - lowestPos + 1;
    if numItem <= INSERT_SORT_NUM_ITEM {
        QSufSortInsertSortSplit(V, I, lowestPos, highestPos, numSortedChar);
        return;
    }

    let v = QSufSortChoosePivot(V, I, lowestPos, highestPos, numSortedChar);
    let mut a = lowestPos;
    let mut b = lowestPos;
    let mut c = highestPos;
    let mut d = highestPos;

    loop {
        while c >= b && V[(I[b as usize] + numSortedChar) as usize] <= v {
            if V[(I[b as usize] + numSortedChar) as usize] == v {
                I.swap(a as usize, b as usize);
                a += 1;
            }
            b += 1;
        }
        while c >= b && V[(I[c as usize] + numSortedChar) as usize] >= v {
            if V[(I[c as usize] + numSortedChar) as usize] == v {
                I.swap(c as usize, d as usize);
                d -= 1;
            }
            c -= 1;
        }
        if b > c {
            break;
        }
        I.swap(b as usize, c as usize);
        b += 1;
        c -= 1;
    }

    let mut s = a - lowestPos;
    let mut t = b - a;
    s = s.min(t);
    let mut l = lowestPos;
    let mut m = b - s;
    while m < b {
        I.swap(l as usize, m as usize);
        l += 1;
        m += 1;
    }

    s = d - c;
    t = highestPos - d;
    s = s.min(t);
    l = b;
    m = highestPos - s + 1;
    while m <= highestPos {
        I.swap(l as usize, m as usize);
        l += 1;
        m += 1;
    }

    s = b - a;
    t = d - c;
    if s > 0 {
        QSufSortSortSplit(V, I, lowestPos, lowestPos + s - 1, numSortedChar);
    }

    a = lowestPos + s;
    b = highestPos - t;
    if a == b {
        V[I[a as usize] as usize] = a;
        I[a as usize] = -1;
    } else {
        c = a;
        while c <= b {
            V[I[c as usize] as usize] = b;
            c += 1;
        }
    }

    if t > 0 {
        QSufSortSortSplit(V, I, highestPos - t + 1, highestPos, numSortedChar);
    }
}

/// Algorithm by Bentley & McIlroy.
///
/// Original C static function `QSufSortChoosePivot` from `minibwa/QSufSort.c:194`.
pub fn QSufSortChoosePivot(
    V: &[i64],
    I: &[i64],
    lowestPos: i64,
    highestPos: i64,
    numSortedChar: i64,
) -> i64 {
    let numItem = highestPos - lowestPos + 1;
    let m = lowestPos + numItem / 2;
    let s = numItem / 8;
    let key1 = V[(I[lowestPos as usize] + numSortedChar) as usize];
    let key2 = V[(I[(lowestPos + s) as usize] + numSortedChar) as usize];
    let key3 = V[(I[(lowestPos + 2 * s) as usize] + numSortedChar) as usize];
    let keyl = if key1 < key2 {
        if key2 < key3 {
            key2
        } else if key1 < key3 {
            key3
        } else {
            key1
        }
    } else if key2 > key3 {
        key2
    } else if key1 > key3 {
        key3
    } else {
        key1
    };
    let key1 = V[(I[(m - s) as usize] + numSortedChar) as usize];
    let key2 = V[(I[m as usize] + numSortedChar) as usize];
    let key3 = V[(I[(m + s) as usize] + numSortedChar) as usize];
    let keym = if key1 < key2 {
        if key2 < key3 {
            key2
        } else if key1 < key3 {
            key3
        } else {
            key1
        }
    } else if key2 > key3 {
        key2
    } else if key1 > key3 {
        key3
    } else {
        key1
    };
    let key1 = V[(I[(highestPos - 2 * s) as usize] + numSortedChar) as usize];
    let key2 = V[(I[(highestPos - s) as usize] + numSortedChar) as usize];
    let key3 = V[(I[highestPos as usize] + numSortedChar) as usize];
    let keyn = if key1 < key2 {
        if key2 < key3 {
            key2
        } else if key1 < key3 {
            key3
        } else {
            key1
        }
    } else if key2 > key3 {
        key2
    } else if key1 > key3 {
        key3
    } else {
        key1
    };
    if keyl < keym {
        if keym < keyn {
            keym
        } else if keyl < keyn {
            keyn
        } else {
            keyl
        }
    } else if keym > keyn {
        keym
    } else if keyl > keyn {
        keyn
    } else {
        keyl
    }
}

/// Quadratic sorting method to use for small subarrays.
///
/// Original C static function `QSufSortInsertSortSplit` from `minibwa/QSufSort.c:227`.
pub fn QSufSortInsertSortSplit(
    V: &mut [i64],
    I: &mut [i64],
    lowestPos: i64,
    highestPos: i64,
    numSortedChar: i64,
) {
    let numItem = highestPos - lowestPos + 1;
    if numItem == 1 {
        // A singleton is already ordered, including when it is the sentinel.
        // Its next rank may lie beyond the logical suffix array.
        let pos = lowestPos as usize;
        V[I[pos] as usize] = lowestPos;
        I[pos] = -1;
        return;
    }
    // The caller sorts at most INSERT_SORT_NUM_ITEM items here, which fit in
    // fixed stack arrays as in C. Larger direct calls use the heap.
    const N: usize = INSERT_SORT_NUM_ITEM as usize;
    let n = numItem as usize;
    let mut key_stack = [0i64; N];
    let mut pos_stack = [0i64; N];
    let mut key_heap;
    let mut pos_heap;
    let (key, pos): (&mut [i64], &mut [i64]) = if n <= N {
        (&mut key_stack[..n], &mut pos_stack[..n])
    } else {
        key_heap = vec![0i64; n];
        pos_heap = vec![0i64; n];
        (&mut key_heap, &mut pos_heap)
    };
    for i in 0..numItem as usize {
        pos[i] = I[lowestPos as usize + i];
        key[i] = V[(pos[i] + numSortedChar) as usize];
    }
    for i in 1..numItem as usize {
        let tmpKey = key[i];
        let tmpPos = pos[i];
        let mut j = i;
        while j > 0 && key[j - 1] > tmpKey {
            key[j] = key[j - 1];
            pos[j] = pos[j - 1];
            j -= 1;
        }
        key[j] = tmpKey;
        pos[j] = tmpPos;
    }

    let mut negativeSortedLength = -1i64;
    let mut i = numItem - 1;
    let mut groupNum = highestPos;
    while i > 0 {
        I[(i + lowestPos) as usize] = pos[i as usize];
        V[I[(i + lowestPos) as usize] as usize] = groupNum;
        if key[(i - 1) as usize] == key[i as usize] {
            negativeSortedLength = 0;
        } else {
            if negativeSortedLength < 0 {
                I[(i + lowestPos) as usize] = negativeSortedLength;
            }
            groupNum = i + lowestPos - 1;
            negativeSortedLength -= 1;
        }
        i -= 1;
    }
    I[lowestPos as usize] = pos[0];
    V[I[lowestPos as usize] as usize] = groupNum;
    if negativeSortedLength < 0 {
        I[lowestPos as usize] = negativeSortedLength;
    }
}

/// Bucketsort for first iteration.
///
/// Input: x[0..n-1] holds integers in the range 1..k-1, all of which appear
/// at least once. x[n] is 0. (This is the corresponding output of transform.) k
/// must be at most n+1. p is array of size n+1 whose contents are disregarded.
///
/// Output: x is V and p is I after the initial sorting stage of the refined
/// suffix sorting algorithm.
///
/// Original C static function `QSufSortBucketSort` from `minibwa/QSufSort.c:288`.
pub fn QSufSortBucketSort(V: &mut [i64], I: &mut [i64], numChar: i64, alphabetSize: i64) {
    for i in 0..alphabetSize as usize {
        I[i] = -1;
    }
    for i in 0..=numChar as usize {
        let c = V[i] as usize;
        V[i] = I[c];
        I[c] = i as i64;
    }
    let mut currentIndex = numChar;
    let mut i = alphabetSize;
    while i > 0 {
        let mut c = I[(i - 1) as usize];
        let mut d = V[c as usize];
        let groupNum = currentIndex;
        V[c as usize] = groupNum;
        if d >= 0 {
            I[currentIndex as usize] = c;
            while d >= 0 {
                c = d;
                d = V[c as usize];
                V[c as usize] = groupNum;
                currentIndex -= 1;
                I[currentIndex as usize] = c;
            }
        } else {
            I[currentIndex as usize] = -1;
        }
        currentIndex -= 1;
        i -= 1;
    }
}

/// Transforms the alphabet of x by attempting to aggregate several symbols into
/// one, while preserving the suffix order of x. The alphabet may also be
/// compacted, so that x on output comprises all integers of the new alphabet
/// with no skipped numbers.
///
/// Input: x is an array of size n+1 whose first n elements are positive
/// integers in the range l..k-1. p is array of size n+1, used for temporary
/// storage. q controls aggregation and compaction by defining the maximum intue
/// for any symbol during transformation: q must be at least k-l; if q<=n,
/// compaction is guaranteed; if k-l>n, compaction is never done; if q is
/// INT_MAX, the maximum number of symbols are aggregated into one.
///
/// Output: Returns an integer j in the range 1..q representing the size of the
/// new alphabet. If j<=n+1, the alphabet is compacted. The global variable r is
/// set to the number of old symbols grouped into one. Only x[n] is 0.
///
/// Original C static function `QSufSortTransform` from `minibwa/QSufSort.c:344`.
pub fn QSufSortTransform(
    V: &mut [i64],
    I: &mut [i64],
    numChar: i64,
    largestInputSymbol: i64,
    smallestInputSymbol: i64,
    maxNewAlphabetSize: i64,
    numSymbolAggregated: &mut i64,
) -> i64 {
    let maxNumInputSymbol = largestInputSymbol - smallestInputSymbol + 1;
    let mut maxNumBit = 0i64;
    let mut i = maxNumInputSymbol;
    while i != 0 {
        maxNumBit += 1;
        i >>= 1;
    }
    let maxSymbol = i64::MAX >> maxNumBit;
    let mut c = maxNumInputSymbol;
    let mut a = 0i64;
    let mut minSymbolInChunk = 0i64;
    let mut maxSymbolInChunk = 0i64;
    while a < numChar && maxSymbolInChunk <= maxSymbol && c <= maxNewAlphabetSize {
        minSymbolInChunk =
            (minSymbolInChunk << maxNumBit) | (V[a as usize] - smallestInputSymbol + 1);
        maxSymbolInChunk = c;
        c = (maxSymbolInChunk << maxNumBit) | maxNumInputSymbol;
        a += 1;
    }

    let mask = (1i64 << ((a - 1) * maxNumBit)) - 1;
    V[numChar as usize] = smallestInputSymbol - 1;
    for i in 0..=maxSymbolInChunk as usize {
        I[i] = 0;
    }
    c = minSymbolInChunk;
    i = a;
    while i <= numChar {
        I[c as usize] = 1;
        c = ((c & mask) << maxNumBit) | (V[i as usize] - smallestInputSymbol + 1);
        i += 1;
    }
    i = 1;
    while i < a {
        I[c as usize] = 1;
        c = (c & mask) << maxNumBit;
        i += 1;
    }
    let mut newAlphabetSize = 1i64;
    for i in 0..=maxSymbolInChunk as usize {
        if I[i] != 0 {
            I[i] = newAlphabetSize;
            newAlphabetSize += 1;
        }
    }
    c = minSymbolInChunk;
    i = 0;
    let mut j = a;
    while j <= numChar {
        V[i as usize] = I[c as usize];
        c = ((c & mask) << maxNumBit) | (V[j as usize] - smallestInputSymbol + 1);
        i += 1;
        j += 1;
    }
    while i < numChar {
        V[i as usize] = I[c as usize];
        c = (c & mask) << maxNumBit;
        i += 1;
    }
    V[numChar as usize] = 0;
    *numSymbolAggregated = a;
    newAlphabetSize
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_sort_split_groups_by_key_on_stack_and_heap_paths() {
        for n in [2usize, 7, 16, 17, 40] {
            // Positions 0..n are sorted by the keys V[pos + 1], with ties.
            let keys: Vec<i64> = (0..n).map(|i| ((i * 7 + 3) % 5) as i64 + 100).collect();
            let mut V = vec![0i64; n + 1];
            for (i, &k) in keys.iter().enumerate() {
                V[i + 1] = k;
            }
            let mut I: Vec<i64> = (0..n as i64).collect();
            QSufSortInsertSortSplit(&mut V, &mut I, 0, n as i64 - 1, 1);
            let mut sorted: Vec<usize> = (0..n).collect();
            sorted.sort_by_key(|&p| keys[p]);
            for (rank, &p) in sorted.iter().enumerate() {
                let group_end = sorted.iter().rposition(|&q| keys[q] == keys[p]).unwrap();
                let group_start = sorted.iter().position(|&q| keys[q] == keys[p]).unwrap();
                assert_eq!(V[p], group_end as i64, "n={n} rank={rank}");
                if group_start == group_end {
                    assert!(I[rank] < 0 || rank > 0 && I[rank - 1] < 0 || I[rank] == p as i64);
                } else {
                    assert!(I[rank] >= 0);
                }
            }
        }
    }

    #[test]
    fn generate_sa_from_inverse_follows_original_one_based_output() {
        let v = vec![2, 0, 3, 1];
        let mut i = vec![0; 4];
        QSufSortGenerateSaFromInverse(&v, &mut i, 3);
        assert_eq!(i, vec![2, 4, 1, 3]);
    }

    #[test]
    fn suffix_sort_matches_naive_suffix_order_for_small_text() {
        let text = [2, 1, 3, 1, 3, 1];
        let n = text.len() as i64;
        let mut v = vec![0i64; text.len() + 1];
        let mut i = vec![0i64; text.len() + 1];
        for (k, &b) in text.iter().enumerate() {
            v[k] = b;
        }
        QSufSortSuffixSort(&mut v, &mut i, n, 3, 1, 0);
        QSufSortGenerateSaFromInverse(&v, &mut i, n);
        let got: Vec<usize> = i.iter().map(|&x| x as usize - 1).collect();
        let mut expected: Vec<usize> = (0..=text.len()).collect();
        expected.sort_by(|&a, &b| text[a..].cmp(&text[b..]));
        assert_eq!(got, expected);
    }
}
