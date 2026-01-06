# Understand the database file

- The primary key for a row is not stored as a value in RecordFormat, but separately in the containing Cell.
- A row stored within RecordFormat may not contain all the columns of the table, due to table evolutions.
- Table indices can be stored as B-Tree. It means the for an interior node, it contains the mapping between indexed value and row id, similar to a leaf node.
