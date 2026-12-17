//! 基于 `similar` 的三路块对齐引擎与冲突解决模型

use similar::{DiffOp, TextDiff};

use crate::merge::ConflictSide;

/// 三路合并区块类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkKind {
    Unchanged,
    /// 仅左侧相对 Base 修改，无冲突
    LeftOnly,
    /// 仅右侧相对 Base 修改，无冲突
    RightOnly,
    /// 双方对同一区间做出了完全相同的修改
    BothSame,
    /// 双方相对 Base 修改不同且重叠/相邻（或无 Base 两路不一致）
    Conflict,
}

/// 区块当前解决状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChunkResolution {
    Unresolved,
    AppliedLeft,
    AppliedRight,
    AppliedBoth,
    Ignored,
    CustomEdited,
}

/// 单个对齐区块
#[derive(Debug, Clone)]
pub struct MergeChunk {
    pub id: usize,
    pub kind: ChunkKind,
    pub resolution: ChunkResolution,
    pub base_lines: Vec<String>,
    pub left_lines: Vec<String>,
    pub right_lines: Vec<String>,
    pub result_lines: Vec<String>,
}

/// 三路（或无 Base 两路）块对齐与解决状态模型
#[derive(Debug, Clone)]
pub struct ThreeWayMergeModel {
    pub chunks: Vec<MergeChunk>,
}

#[derive(Debug, Clone, Copy)]
struct EditHunk {
    base_start: usize,
    base_end: usize,
    side_start: usize,
    side_end: usize,
}

impl ThreeWayMergeModel {
    /// 构建三路对齐模型；当 `base` 为 `None`（如 `AA` 双端新增）时退化为 `left` vs `right` 两路对齐。
    pub fn build(base: Option<&str>, left: Option<&str>, right: Option<&str>) -> Self {
        let left_lines = split_lines(left.unwrap_or_default());
        let right_lines = split_lines(right.unwrap_or_default());

        let chunks = match base {
            Some(base_text) => {
                let base_lines = split_lines(base_text);
                build_three_way(&base_lines, &left_lines, &right_lines)
            }
            None => build_two_way(&left_lines, &right_lines),
        };

        Self { chunks }
    }

    /// 一键采纳所有仍处于 `Unresolved` 状态的 `LeftOnly` / `RightOnly` / `BothSame` 无冲突块，返回本次应用块数。
    pub fn apply_non_conflicting(&mut self) -> usize {
        let mut applied = 0;
        for chunk in &mut self.chunks {
            if chunk.resolution != ChunkResolution::Unresolved {
                continue;
            }
            match chunk.kind {
                ChunkKind::LeftOnly => {
                    chunk.result_lines = chunk.left_lines.clone();
                    chunk.resolution = ChunkResolution::AppliedLeft;
                    applied += 1;
                }
                ChunkKind::RightOnly => {
                    chunk.result_lines = chunk.right_lines.clone();
                    chunk.resolution = ChunkResolution::AppliedRight;
                    applied += 1;
                }
                ChunkKind::BothSame => {
                    chunk.result_lines = chunk.left_lines.clone();
                    chunk.resolution = ChunkResolution::AppliedBoth;
                    applied += 1;
                }
                ChunkKind::Unchanged | ChunkKind::Conflict => {}
            }
        }
        applied
    }

    /// 采纳指定区块的一侧内容
    pub fn accept_side(&mut self, chunk_id: usize, side: ConflictSide) {
        let Some(chunk) = self.chunks.iter_mut().find(|c| c.id == chunk_id) else {
            return;
        };
        match side {
            ConflictSide::Left => {
                chunk.result_lines = chunk.left_lines.clone();
                chunk.resolution = ChunkResolution::AppliedLeft;
            }
            ConflictSide::Right => {
                chunk.result_lines = chunk.right_lines.clone();
                chunk.resolution = ChunkResolution::AppliedRight;
            }
        }
    }

    /// 采纳指定区块双侧内容（按 `left_first` 决定左右拼接顺序）
    pub fn accept_both(&mut self, chunk_id: usize, left_first: bool) {
        let Some(chunk) = self.chunks.iter_mut().find(|c| c.id == chunk_id) else {
            return;
        };
        let mut combined = Vec::with_capacity(chunk.left_lines.len() + chunk.right_lines.len());
        if left_first {
            combined.extend(chunk.left_lines.iter().cloned());
            combined.extend(chunk.right_lines.iter().cloned());
        } else {
            combined.extend(chunk.right_lines.iter().cloned());
            combined.extend(chunk.left_lines.iter().cloned());
        }
        chunk.result_lines = combined;
        chunk.resolution = ChunkResolution::AppliedBoth;
    }

    /// 忽略指定区块某侧修改：单侧修改退回 `base_lines` 并标为 `Ignored`，冲突块则等同采纳另一侧。
    pub fn ignore_side(&mut self, chunk_id: usize, side: ConflictSide) {
        let Some(chunk) = self.chunks.iter_mut().find(|c| c.id == chunk_id) else {
            return;
        };
        match chunk.kind {
            ChunkKind::Unchanged => {}
            ChunkKind::LeftOnly => {
                if side == ConflictSide::Left {
                    chunk.result_lines = chunk.base_lines.clone();
                    chunk.resolution = ChunkResolution::Ignored;
                }
            }
            ChunkKind::RightOnly => {
                if side == ConflictSide::Right {
                    chunk.result_lines = chunk.base_lines.clone();
                    chunk.resolution = ChunkResolution::Ignored;
                }
            }
            ChunkKind::BothSame => {
                chunk.result_lines = chunk.base_lines.clone();
                chunk.resolution = ChunkResolution::Ignored;
            }
            ChunkKind::Conflict => match side {
                ConflictSide::Left => {
                    chunk.result_lines = chunk.right_lines.clone();
                    chunk.resolution = ChunkResolution::AppliedRight;
                }
                ConflictSide::Right => {
                    chunk.result_lines = chunk.left_lines.clone();
                    chunk.resolution = ChunkResolution::AppliedLeft;
                }
            },
        }
    }

    /// 返回所有未解决 `Conflict` 块的下标列表
    pub fn unresolved_conflict_indices(&self) -> Vec<usize> {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, chunk)| {
                (chunk.kind == ChunkKind::Conflict
                    && chunk.resolution == ChunkResolution::Unresolved)
                    .then_some(idx)
            })
            .collect()
    }

    /// 顺序查找（越界时循环回绕）下一处 `Conflict` 块下标
    pub fn next_conflict_chunk(&self, after_chunk: Option<usize>) -> Option<usize> {
        let conflicts = self.all_conflict_indices();
        if conflicts.is_empty() {
            return None;
        }
        match after_chunk {
            Some(cur) => conflicts
                .iter()
                .copied()
                .find(|&idx| idx > cur)
                .or_else(|| conflicts.first().copied()),
            None => conflicts.first().copied(),
        }
    }

    /// 顺序查找（越界时循环回绕）上一处 `Conflict` 块下标
    pub fn prev_conflict_chunk(&self, before_chunk: Option<usize>) -> Option<usize> {
        let conflicts = self.all_conflict_indices();
        if conflicts.is_empty() {
            return None;
        }
        match before_chunk {
            Some(cur) => conflicts
                .iter()
                .copied()
                .rfind(|&idx| idx < cur)
                .or_else(|| conflicts.last().copied()),
            None => conflicts.last().copied(),
        }
    }

    /// 输出当前中栏合并结果文本；未解决的 `Conflict` 块保留标准冲突标记。
    pub fn render_result_text(&self, left_label: &str, right_label: &str) -> String {
        let mut lines = Vec::new();
        for chunk in &self.chunks {
            push_chunk_output_lines(chunk, left_label, right_label, &mut lines);
        }
        lines.join("\n")
    }

    /// 计算指定 `chunk_id` 在 `render_result_text` 中的 0-based 行范围 `[start_line, end_line_exclusive)`
    pub fn chunk_line_range_in_result(
        &self,
        chunk_id: usize,
        _left_label: &str,
        _right_label: &str,
    ) -> (usize, usize) {
        let mut cursor = 0usize;
        for chunk in &self.chunks {
            let len = chunk_output_line_count(chunk);
            if chunk.id == chunk_id {
                return (cursor, cursor + len);
            }
            cursor += len;
        }
        (cursor, cursor)
    }

    /// 扫描文本中残留的冲突标记行，返回 1-based 行号列表。
    pub fn find_conflict_markers(text: &str) -> Vec<usize> {
        let mut marker_lines = Vec::new();
        for (idx, raw_line) in text.lines().enumerate() {
            let line = raw_line.trim_end_matches('\r');
            let is_marker = line.starts_with("<<<<<<< ")
                || line == "<<<<<<<"
                || line.trim_end() == "======="
                || line.starts_with(">>>>>>> ")
                || line == ">>>>>>>"
                || line.starts_with("||||||| ")
                || line == "|||||||";
            if is_marker {
                marker_lines.push(idx + 1);
            }
        }
        marker_lines
    }

    fn all_conflict_indices(&self) -> Vec<usize> {
        self.chunks
            .iter()
            .enumerate()
            .filter_map(|(idx, chunk)| (chunk.kind == ChunkKind::Conflict).then_some(idx))
            .collect()
    }
}

fn split_lines(text: &str) -> Vec<String> {
    if text.is_empty() {
        return Vec::new();
    }
    text.lines()
        .map(|line| line.trim_end_matches('\r').to_string())
        .collect()
}

/// 为每行统一补齐 `\n` 后再交由 `TextDiff::from_lines` 比对，避免文件末尾有无换行符造成伪差异。
fn lines_to_diff_input(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn op_edit_ranges(op: &DiffOp) -> Option<(usize, usize, usize, usize)> {
    match *op {
        DiffOp::Equal { .. } => None,
        DiffOp::Delete {
            old_index,
            old_len,
            new_index,
        } => Some((old_index, old_index + old_len, new_index, new_index)),
        DiffOp::Insert {
            old_index,
            new_index,
            new_len,
        } => Some((old_index, old_index, new_index, new_index + new_len)),
        DiffOp::Replace {
            old_index,
            old_len,
            new_index,
            new_len,
        } => Some((
            old_index,
            old_index + old_len,
            new_index,
            new_index + new_len,
        )),
    }
}

fn collect_edit_hunks(base_input: &str, side_input: &str) -> Vec<EditHunk> {
    let diff = TextDiff::from_lines(base_input, side_input);
    let mut hunks: Vec<EditHunk> = Vec::new();
    for op in diff.ops() {
        let Some((base_start, base_end, side_start, side_end)) = op_edit_ranges(op) else {
            continue;
        };
        match hunks.last_mut() {
            Some(last) if last.base_end >= base_start => {
                last.base_end = last.base_end.max(base_end);
                last.side_end = last.side_end.max(side_end);
            }
            _ => {
                hunks.push(EditHunk {
                    base_start,
                    base_end,
                    side_start,
                    side_end,
                });
            }
        }
    }
    hunks
}

fn slice_side_for_region(
    base_lines: &[String],
    side_lines: &[String],
    hunks: &[EditHunk],
    region_start: usize,
    region_end: usize,
) -> Vec<String> {
    if hunks.is_empty() {
        return base_lines[region_start..region_end].to_vec();
    }
    let first = &hunks[0];
    let last = &hunks[hunks.len() - 1];
    let prefix = first.base_start - region_start;
    let suffix = region_end - last.base_end;
    let side_start = first.side_start - prefix;
    let side_end = last.side_end + suffix;
    side_lines[side_start..side_end].to_vec()
}

fn build_three_way(
    base_lines: &[String],
    left_lines: &[String],
    right_lines: &[String],
) -> Vec<MergeChunk> {
    let base_input = lines_to_diff_input(base_lines);
    let left_input = lines_to_diff_input(left_lines);
    let right_input = lines_to_diff_input(right_lines);

    let left_hunks = collect_edit_hunks(&base_input, &left_input);
    let right_hunks = collect_edit_hunks(&base_input, &right_input);

    let mut chunks = Vec::new();
    let mut base_cursor = 0usize;
    let mut li = 0usize;
    let mut ri = 0usize;

    while li < left_hunks.len() || ri < right_hunks.len() {
        let next_base_start = match (left_hunks.get(li), right_hunks.get(ri)) {
            (Some(l), Some(r)) => l.base_start.min(r.base_start),
            (Some(l), None) => l.base_start,
            (None, Some(r)) => r.base_start,
            (None, None) => break,
        };

        if base_cursor < next_base_start {
            let unchanged = base_lines[base_cursor..next_base_start].to_vec();
            chunks.push(MergeChunk {
                id: chunks.len(),
                kind: ChunkKind::Unchanged,
                resolution: ChunkResolution::AppliedBoth,
                base_lines: unchanged.clone(),
                left_lines: unchanged.clone(),
                right_lines: unchanged.clone(),
                result_lines: unchanged,
            });
        }

        let region_start = next_base_start;
        let mut region_end = next_base_start;
        let l_start_idx = li;
        let r_start_idx = ri;

        // 归并所有与当前改动区间重叠或相邻（<= region_end）的左右侧编辑块
        loop {
            let mut advanced = false;
            if let Some(l) = left_hunks.get(li) {
                if l.base_start <= region_end {
                    region_end = region_end.max(l.base_end);
                    li += 1;
                    advanced = true;
                }
            }
            if let Some(r) = right_hunks.get(ri) {
                if r.base_start <= region_end {
                    region_end = region_end.max(r.base_end);
                    ri += 1;
                    advanced = true;
                }
            }
            if !advanced {
                break;
            }
        }

        let region_base = base_lines[region_start..region_end].to_vec();
        let region_left = slice_side_for_region(
            base_lines,
            left_lines,
            &left_hunks[l_start_idx..li],
            region_start,
            region_end,
        );
        let region_right = slice_side_for_region(
            base_lines,
            right_lines,
            &right_hunks[r_start_idx..ri],
            region_start,
            region_end,
        );

        let has_left = li > l_start_idx;
        let has_right = ri > r_start_idx;
        let kind = match (has_left, has_right) {
            (true, false) => ChunkKind::LeftOnly,
            (false, true) => ChunkKind::RightOnly,
            (true, true) => {
                if region_left == region_right {
                    ChunkKind::BothSame
                } else {
                    ChunkKind::Conflict
                }
            }
            (false, false) => ChunkKind::Unchanged,
        };

        let (resolution, result_lines) = match kind {
            ChunkKind::Unchanged => (ChunkResolution::AppliedBoth, region_left.clone()),
            ChunkKind::LeftOnly
            | ChunkKind::RightOnly
            | ChunkKind::BothSame
            | ChunkKind::Conflict => (ChunkResolution::Unresolved, region_base.clone()),
        };

        chunks.push(MergeChunk {
            id: chunks.len(),
            kind,
            resolution,
            base_lines: region_base,
            left_lines: region_left,
            right_lines: region_right,
            result_lines,
        });

        base_cursor = region_end;
    }

    if base_cursor < base_lines.len() {
        let unchanged = base_lines[base_cursor..].to_vec();
        chunks.push(MergeChunk {
            id: chunks.len(),
            kind: ChunkKind::Unchanged,
            resolution: ChunkResolution::AppliedBoth,
            base_lines: unchanged.clone(),
            left_lines: unchanged.clone(),
            right_lines: unchanged.clone(),
            result_lines: unchanged,
        });
    }

    chunks
}

fn build_two_way(left_lines: &[String], right_lines: &[String]) -> Vec<MergeChunk> {
    let left_input = lines_to_diff_input(left_lines);
    let right_input = lines_to_diff_input(right_lines);
    let diff = TextDiff::from_lines(&left_input, &right_input);

    let mut chunks = Vec::new();
    let mut pending_conflict: Option<(usize, usize, usize, usize)> = None;

    let flush_conflict =
        |chunks: &mut Vec<MergeChunk>, pending: &mut Option<(usize, usize, usize, usize)>| {
            if let Some((ls, le, rs, re)) = pending.take() {
                chunks.push(MergeChunk {
                    id: chunks.len(),
                    kind: ChunkKind::Conflict,
                    resolution: ChunkResolution::Unresolved,
                    base_lines: Vec::new(),
                    left_lines: left_lines[ls..le].to_vec(),
                    right_lines: right_lines[rs..re].to_vec(),
                    result_lines: Vec::new(),
                });
            }
        };

    for op in diff.ops() {
        if let Some((ls, le, rs, re)) = op_edit_ranges(op) {
            pending_conflict = Some(match pending_conflict {
                Some((pls, _, prs, _)) => (pls, le, prs, re),
                None => (ls, le, rs, re),
            });
            continue;
        }

        flush_conflict(&mut chunks, &mut pending_conflict);

        if let DiffOp::Equal {
            old_index,
            new_index,
            len,
        } = *op
        {
            if len > 0 {
                let left_slice = left_lines[old_index..old_index + len].to_vec();
                let right_slice = right_lines[new_index..new_index + len].to_vec();
                chunks.push(MergeChunk {
                    id: chunks.len(),
                    kind: ChunkKind::Unchanged,
                    resolution: ChunkResolution::AppliedBoth,
                    base_lines: Vec::new(),
                    left_lines: left_slice.clone(),
                    right_lines: right_slice,
                    result_lines: left_slice,
                });
            }
        }
    }

    flush_conflict(&mut chunks, &mut pending_conflict);
    chunks
}

fn is_unresolved_conflict(chunk: &MergeChunk) -> bool {
    chunk.kind == ChunkKind::Conflict && chunk.resolution == ChunkResolution::Unresolved
}

fn chunk_output_line_count(chunk: &MergeChunk) -> usize {
    if is_unresolved_conflict(chunk) {
        3 + chunk.left_lines.len() + chunk.right_lines.len()
    } else {
        chunk.result_lines.len()
    }
}

fn push_chunk_output_lines(
    chunk: &MergeChunk,
    left_label: &str,
    right_label: &str,
    out: &mut Vec<String>,
) {
    if is_unresolved_conflict(chunk) {
        out.push(format!("<<<<<<< {left_label}"));
        out.extend(chunk.left_lines.iter().cloned());
        out.push("=======".to_string());
        out.extend(chunk.right_lines.iter().cloned());
        out.push(format!(">>>>>>> {right_label}"));
    } else {
        out.extend(chunk.result_lines.iter().cloned());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_covers_all_chunk_kinds_and_apply_non_conflicting() {
        let base = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let left = "a\nb_left\nc\nd_same\ne\nf_left\ng\nh\n";
        let right = "a\nb\nc\nd_same\ne\nf_right\ng\nh_right\n";

        let mut model = ThreeWayMergeModel::build(Some(base), Some(left), Some(right));
        let kinds: Vec<ChunkKind> = model.chunks.iter().map(|c| c.kind).collect();
        assert_eq!(
            kinds,
            vec![
                ChunkKind::Unchanged, // a
                ChunkKind::LeftOnly,  // b -> b_left
                ChunkKind::Unchanged, // c
                ChunkKind::BothSame,  // d -> d_same
                ChunkKind::Unchanged, // e
                ChunkKind::Conflict,  // f -> f_left vs f_right
                ChunkKind::Unchanged, // g
                ChunkKind::RightOnly, // h -> h_right
            ]
        );

        assert_eq!(model.unresolved_conflict_indices(), vec![5]);
        assert_eq!(model.apply_non_conflicting(), 3);
        assert_eq!(model.chunks[1].resolution, ChunkResolution::AppliedLeft);
        assert_eq!(model.chunks[3].resolution, ChunkResolution::AppliedBoth);
        assert_eq!(model.chunks[7].resolution, ChunkResolution::AppliedRight);
        // 再次调用应幂等返回 0
        assert_eq!(model.apply_non_conflicting(), 0);

        let rendered_unresolved = model.render_result_text("feature", "main");
        assert_eq!(
            rendered_unresolved,
            "a\nb_left\nc\nd_same\ne\n<<<<<<< feature\nf_left\n=======\nf_right\n>>>>>>> main\ng\nh_right"
        );
        assert_eq!(
            ThreeWayMergeModel::find_conflict_markers(&rendered_unresolved),
            vec![6, 8, 10]
        );
    }

    #[test]
    fn two_way_no_base_both_added_alignment() {
        let left = "header\nleft_1\nleft_2\nfooter\n";
        let right = "header\nright_1\nfooter\n";

        let mut model = ThreeWayMergeModel::build(None, Some(left), Some(right));
        assert_eq!(model.chunks.len(), 3);
        assert_eq!(model.chunks[0].kind, ChunkKind::Unchanged);
        assert!(model.chunks[0].base_lines.is_empty());
        assert_eq!(model.chunks[1].kind, ChunkKind::Conflict);
        assert!(model.chunks[1].base_lines.is_empty());
        assert_eq!(model.chunks[1].left_lines, vec!["left_1", "left_2"]);
        assert_eq!(model.chunks[1].right_lines, vec!["right_1"]);
        assert_eq!(model.chunks[2].kind, ChunkKind::Unchanged);

        model.accept_side(model.chunks[1].id, ConflictSide::Left);
        assert!(model.unresolved_conflict_indices().is_empty());
        assert_eq!(
            model.render_result_text("L", "R"),
            "header\nleft_1\nleft_2\nfooter"
        );
    }

    #[test]
    fn accept_side_accept_both_and_ignore_side_semantics() {
        let base = "1\n2\n3\n4\n5\n";
        let left = "1_L\n2\n3_L\n4\n5\n";
        let right = "1\n2\n3_R\n4\n5_R\n";

        let mut model = ThreeWayMergeModel::build(Some(base), Some(left), Some(right));
        // chunks: [0: LeftOnly(1), 1: Unchanged(2), 2: Conflict(3), 3: Unchanged(4), 4: RightOnly(5)]
        assert_eq!(model.chunks[0].kind, ChunkKind::LeftOnly);
        assert_eq!(model.chunks[2].kind, ChunkKind::Conflict);
        assert_eq!(model.chunks[4].kind, ChunkKind::RightOnly);

        // 单侧忽略退回 base 并标为 Ignored
        model.ignore_side(0, ConflictSide::Left);
        assert_eq!(model.chunks[0].resolution, ChunkResolution::Ignored);
        assert_eq!(model.chunks[0].result_lines, vec!["1"]);

        // 冲突块忽略左侧等价于采纳右侧
        model.ignore_side(2, ConflictSide::Left);
        assert_eq!(model.chunks[2].resolution, ChunkResolution::AppliedRight);
        assert_eq!(model.chunks[2].result_lines, vec!["3_R"]);

        // accept_both 拼接两侧（left_first = true / false）
        model.accept_both(2, true);
        assert_eq!(model.chunks[2].resolution, ChunkResolution::AppliedBoth);
        assert_eq!(model.chunks[2].result_lines, vec!["3_L", "3_R"]);

        model.accept_both(2, false);
        assert_eq!(model.chunks[2].result_lines, vec!["3_R", "3_L"]);

        // accept_side 右侧
        model.accept_side(4, ConflictSide::Right);
        assert_eq!(model.chunks[4].resolution, ChunkResolution::AppliedRight);
        assert_eq!(model.chunks[4].result_lines, vec!["5_R"]);
    }

    #[test]
    fn conflict_navigation_and_line_ranges() {
        let base = "a\nb\nc\nd\ne\n";
        let left = "a_L\nb\nc\nd_L\ne\n";
        let right = "a_R\nb\nc\nd_R\ne\n";

        let mut model = ThreeWayMergeModel::build(Some(base), Some(left), Some(right));
        // chunks: [0: Conflict(a), 1: Unchanged(b,c), 2: Conflict(d), 3: Unchanged(e)]
        assert_eq!(model.next_conflict_chunk(None), Some(0));
        assert_eq!(model.next_conflict_chunk(Some(0)), Some(2));
        assert_eq!(model.next_conflict_chunk(Some(2)), Some(0));
        assert_eq!(model.prev_conflict_chunk(None), Some(2));
        assert_eq!(model.prev_conflict_chunk(Some(2)), Some(0));
        assert_eq!(model.prev_conflict_chunk(Some(0)), Some(2));

        // 未解决前 chunk 0 占 5 行 (0..5)，chunk 1 占 2 行 (5..7)，chunk 2 占 5 行 (7..12)，chunk 3 占 1 行 (12..13)
        assert_eq!(model.chunk_line_range_in_result(0, "L", "R"), (0, 5));
        assert_eq!(model.chunk_line_range_in_result(1, "L", "R"), (5, 7));
        assert_eq!(model.chunk_line_range_in_result(2, "L", "R"), (7, 12));
        assert_eq!(model.chunk_line_range_in_result(3, "L", "R"), (12, 13));

        // 解决 chunk 0 后，chunk 0 缩为 1 行 (0..1)，后续范围同步前移
        model.accept_side(0, ConflictSide::Left);
        assert_eq!(model.chunk_line_range_in_result(0, "L", "R"), (0, 1));
        assert_eq!(model.chunk_line_range_in_result(1, "L", "R"), (1, 3));
        assert_eq!(model.chunk_line_range_in_result(2, "L", "R"), (3, 8));
        assert_eq!(model.chunk_line_range_in_result(3, "L", "R"), (8, 9));

        let rendered = model.render_result_text("L", "R");
        let total_lines = rendered.lines().count();
        assert_eq!(total_lines, 9);
    }

    #[test]
    fn edge_cases_empty_eof_newline_and_consecutive_deletions() {
        // 1. 全空文件
        let empty = ThreeWayMergeModel::build(Some(""), Some(""), Some(""));
        assert!(empty.chunks.is_empty());
        assert_eq!(empty.render_result_text("L", "R"), "");
        assert_eq!(empty.next_conflict_chunk(None), None);
        assert_eq!(empty.prev_conflict_chunk(None), None);

        // 2. 末尾无换行 vs 有换行稳定性 & 末尾追加
        let base = "line1\nline2";
        let left = "line1\nline2\nline3\n";
        let right = "line0\nline1\nline2";
        let mut eof_model = ThreeWayMergeModel::build(Some(base), Some(left), Some(right));
        assert_eq!(eof_model.apply_non_conflicting(), 2);
        assert_eq!(
            eof_model.render_result_text("L", "R"),
            "line0\nline1\nline2\nline3"
        );

        // 3. 连续删除重叠冲突
        let del_base = "1\n2\n3\n4\n5";
        let del_left = "1\n5";
        let del_right = "1\n2\n4\n5";
        let del_model = ThreeWayMergeModel::build(Some(del_base), Some(del_left), Some(del_right));
        assert_eq!(del_model.chunks.len(), 3);
        assert_eq!(del_model.chunks[1].kind, ChunkKind::Conflict);
        assert_eq!(del_model.chunks[1].base_lines, vec!["2", "3", "4"]);
        assert!(del_model.chunks[1].left_lines.is_empty());
        assert_eq!(del_model.chunks[1].right_lines, vec!["2", "4"]);

        // 4. 冲突标记扫描（含 diff3 ||||||| 与 CRLF）
        let text = "ok\r\n<<<<<<< ours\r\na\r\n||||||| base\r\nx\r\n=======\r\nb\r\n>>>>>>> theirs\r\n";
        assert_eq!(
            ThreeWayMergeModel::find_conflict_markers(text),
            vec![2, 4, 6, 8]
        );
    }
}
