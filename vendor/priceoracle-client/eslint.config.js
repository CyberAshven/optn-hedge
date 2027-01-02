// @ts-check

import eslint from '@eslint/js';
import tseslint from 'typescript-eslint';

export default tseslint.config(
  eslint.configs.recommended,
  ...tseslint.configs.recommended,
  {
    // Ignore the following directory patterns.
    ignores: [
      '**/dist/**',
      '**/docs/**',
      '**/examples/**',
      '**/experiments/**',
      '**/node_modules/**',
    ],
  },
  {
    rules: {
      // Allow unused variables if they're prefixed with '_'.
      '@typescript-eslint/no-unused-vars': [
        'warn',
        {
          argsIgnorePattern: '^_',
          varsIgnorePattern: '^_',
          caughtErrorsIgnorePattern: '^_',
        },
      ],
    },
  },
);
