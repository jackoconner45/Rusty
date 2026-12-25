#!/usr/bin/env node
// Compare two normalized transcript artifacts, ignoring JSON object key order.
// Usage: node compare.mjs <kind> <label> <left> <right>

import fs from "node:fs";

function readJsonl(path) {
	return fs
		.readFileSync(path, "utf8")
		.trim()
		.split("\n")
		.filter(Boolean)
		.map((line) => JSON.parse(line));
}

function semanticEqual(left, right) {
	if (left === right) return true;
	if (typeof left !== typeof right || left === null || right === null || typeof left !== "object") return false;
	if (Array.isArray(left) !== Array.isArray(right) || left.length !== right.length) return false;
	if (Array.isArray(left)) return left.every((item, index) => semanticEqual(item, right[index]));
	const leftKeys = Object.keys(left);
	const rightKeys = Object.keys(right);
	if (leftKeys.length !== rightKeys.length) return false;
	return leftKeys.every((key) => Object.hasOwn(right, key) && semanticEqual(left[key], right[key]));
}

const [kind, label, leftPath, rightPath] = process.argv.slice(2);
let left;
let right;
if (kind === "jsonl" || kind === "requests") {
	const leftText = fs.readFileSync(leftPath, "utf8");
	const rightText = fs.readFileSync(rightPath, "utf8");
	if (!leftText.trim() && !rightText.trim()) {
		console.log(`${label}: ok`);
		process.exit(0);
	}
	left = readJsonl(leftPath);
	right = readJsonl(rightPath);
} else {
	left = fs.readFileSync(leftPath, "utf8");
	right = fs.readFileSync(rightPath, "utf8");
}
if (semanticEqual(left, right)) {
	console.log(`${label}: ok`);
	process.exit(0);
}
console.log(`${label}: FAIL`);
let printed = 0;
function clip(value) {
	return JSON.stringify(value)?.slice(0, 400);
}
function firstDiff(a, b, path = "$") {
	if (semanticEqual(a, b)) return;
	if (printed >= 20) return;
	if (typeof a !== typeof b || a === null || b === null || typeof a !== "object") {
		console.log(`  ${path}\n    pi:    ${clip(a)}\n    rusty: ${clip(b)}`);
		printed++;
		return;
	}
	if (Array.isArray(a) !== Array.isArray(b) || a.length !== b.length) {
		console.log(`  ${path}\n    pi:    ${clip(a)}\n    rusty: ${clip(b)}`);
		printed++;
		return;
	}
	if (Array.isArray(a)) {
		for (let index = 0; index < a.length; index++) firstDiff(a[index], b[index], `${path}[${index}]`);
		return;
	}
	for (const key of new Set([...Object.keys(a), ...Object.keys(b)])) {
		firstDiff(a[key], b[key], `${path}.${key}`);
	}
}
firstDiff(left, right);
process.exit(1);
