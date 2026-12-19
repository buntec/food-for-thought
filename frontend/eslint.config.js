import js from '@eslint/js'
import hooks from 'eslint-plugin-react-hooks'
import ts from 'typescript-eslint'
import { defineConfig } from 'eslint/config'

export default defineConfig(
  { ignores: ['dist/**', 'src/themes/reader/reader.*'] },
  js.configs.recommended,
  ts.configs.recommended,
  hooks.configs.flat.recommended,
  // Plain JavaScript for Node.js, without types that know its globals.
  { files: ['scripts/*.mjs'], rules: { 'no-undef': 'off' } },
)
